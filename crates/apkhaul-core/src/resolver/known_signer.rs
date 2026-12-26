use std::sync::Arc;

use serde::Serialize;
use tokio::task::JoinSet;

use super::signer::names;
use super::{DownloadedVariant, PackageRequest};
use crate::archive::PackageInfo;
use crate::error::describe;
use crate::model::{Checksum, PackageId};
use crate::signers::{SignerLookup, SignerSource};
use crate::store::StoreCapabilities;
use crate::{Error, Result};

/// What to do with a package if the request has no [`SignerPin`](super::SignerPin). It isn't about stores
/// that [vouch for the signer](StoreCapabilities::vouches_for_signer).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SignerPolicy {
    /// Refuse it if it has another signer than Google Play shows. Accept it if Google Play shows none.
    #[default]
    RefuseOther,
    /// Refuse it unless it has a signer that Google Play shows.
    RequireKnown,
    /// Accept it in any case, and only report what Google Play shows.
    AcceptAny,
}

/// Whether somebody other than the package itself shows that the right one has signed it.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignerCheck {
    /// The request named the signer.
    Expected,
    /// The store [vouches for it](StoreCapabilities::vouches_for_signer).
    Vouched,
    /// Google Play shows the same one, or the one that it has replaced.
    Match {
        /// Where that is from.
        source: SignerSource,
    },
    /// Google Play shows another one, and the request accepts that.
    Mismatch {
        /// Where that is from.
        source: SignerSource,
        /// The certificates that Google Play shows.
        known: Vec<Checksum>,
        /// Why Google Play itself doesn't confirm what the local list says, which can be outdated.
        error: Option<Error>,
    },
    /// Google Play doesn't have the app.
    NotListed {
        /// Where that is from. It is the local list only if Google Play itself isn't asked.
        source: SignerSource,
    },
    /// Google Play couldn't be asked, or its answer can't be read.
    LookupFailed {
        /// What happened.
        error: Error,
    },
    /// There is no lookup.
    Off,
}

/// What a lookup has said.
struct Answer {
    source: SignerSource,
    signers: Result<Vec<Checksum>>,
    /// How many lookups come after it.
    left: usize,
}

/// The signers that Google Play shows for the requested package. All stores of a search share it.
pub(super) struct KnownSigners<'a> {
    request: &'a PackageRequest,
    lookups: &'a [Arc<dyn SignerLookup>],
    /// The lookup, while it runs. It ends with the search.
    task: JoinSet<Option<Answer>>,
    answer: Option<Answer>,
}

impl<'a> KnownSigners<'a> {
    pub(super) fn new(request: &'a PackageRequest, lookups: &'a [Arc<dyn SignerLookup>]) -> Self {
        Self {
            request,
            lookups,
            task: JoinSet::new(),
            answer: None,
        }
    }

    /// Starts the lookup, if one is needed for a store that has a release. If the signer has to be known,
    /// this waits for the answer, because a download would be in vain without one.
    pub(super) async fn prepare(&mut self, store: StoreCapabilities) -> Result<()> {
        if self.without_lookup(store)?.is_some() {
            return Ok(());
        }
        if self.answer.is_none() && self.task.is_empty() {
            self.start(self.lookups);
        }
        if !self.is_required() {
            return Ok(());
        }
        let answer = self.take_answer().await;
        let result = self.check_known(&answer);
        self.answer = Some(answer);
        result
    }

    /// Checks who signed what a store has delivered.
    pub(super) async fn check(
        &mut self,
        store: StoreCapabilities,
        variants: &[DownloadedVariant],
    ) -> Result<SignerCheck> {
        if let Some(check) = self.without_lookup(store)? {
            return Ok(check);
        }
        let mut answer = self.take_answer().await;
        self.check_known(&answer)?;
        loop {
            let Answer {
                source,
                signers,
                left,
            } = answer;
            let known = match signers {
                Ok(known) => known,
                Err(Error::NotFound(_)) => return Ok(SignerCheck::NotListed { source }),
                Err(error) => return Ok(SignerCheck::LookupFailed { error }),
            };
            let mut packages = variants.iter().map(|variant| &variant.package);
            let Some(other) = packages.find(|package| !is_signed_by_one_of(package, &known)) else {
                return Ok(SignerCheck::Match { source });
            };
            let mut unconfirmed = None;
            if left > 0 {
                // The developer can have published the app again with another key.
                self.start(&self.lookups[self.lookups.len() - left..]);
                let newer = self.take_answer().await;
                match newer.signers {
                    Ok(_) => {
                        answer = newer;
                        continue;
                    }
                    Err(error) => unconfirmed = Some(error),
                }
            }
            if self.request.signer_policy == SignerPolicy::AcceptAny {
                return Ok(SignerCheck::Mismatch {
                    source,
                    known,
                    error: unconfirmed,
                });
            }
            let reason = match unconfirmed {
                None => String::new(),
                Some(Error::NotFound(_)) => ", and Google Play doesn't have it now".to_owned(),
                Some(error) => format!(", and asking Google Play failed: {}", describe(&error)),
            };
            let shown: Vec<_> = known.iter().map(ToString::to_string).collect();
            let shown_by = match source {
                SignerSource::LocalList => "the local list of signers has",
                SignerSource::GooglePlay => "Google Play shows",
            };
            let error = Error::SignatureMismatch(format!(
                "it is signed by {}, but {shown_by} {}{reason}",
                names(&other.signers),
                shown.join(" or ")
            ));
            // The next store needs it too.
            self.answer = Some(Answer {
                source,
                signers: Ok(known),
                left,
            });
            return Err(error);
        }
    }

    /// The result, if it doesn't depend on a lookup. It is an error if it should, but there is none.
    fn without_lookup(&self, store: StoreCapabilities) -> Result<Option<SignerCheck>> {
        if self.request.signers.is_some() {
            Ok(Some(SignerCheck::Expected))
        } else if store.vouches_for_signer {
            Ok(Some(SignerCheck::Vouched))
        } else if !self.lookups.is_empty() {
            Ok(None)
        } else if self.is_required() {
            let reason = "there is no local list of signers, and asking Google Play is turned off";
            Err(self.unknown(Some(reason.into())))
        } else {
            Ok(Some(SignerCheck::Off))
        }
    }

    fn is_required(&self) -> bool {
        self.request.signer_policy == SignerPolicy::RequireKnown
    }

    fn unknown(&self, reason: Option<String>) -> Error {
        Error::SignerUnknown {
            package: self.request.package_id.clone(),
            reason,
        }
    }

    /// Starts to ask these lookups, which are the last ones.
    fn start(&mut self, lookups: &[Arc<dyn SignerLookup>]) {
        let (lookups, package) = (lookups.to_vec(), self.request.package_id.clone());
        self.task.spawn(ask(lookups, package));
    }

    /// Waits for the answer. Whoever needs it again has to put it back.
    async fn take_answer(&mut self) -> Answer {
        if let Some(answer) = self.answer.take() {
            return answer;
        }
        let answer = self.task.join_next().await.and_then(Result::ok).flatten();
        // The message of a panic isn't repeated, because it can have a part of the answer.
        answer.unwrap_or_else(|| Answer {
            source: SignerSource::GooglePlay,
            signers: Err(Error::Parse(
                "a bug in apkhaul made the lookup of the signer fail".into(),
            )),
            left: 0,
        })
    }

    /// Fails if the signer has to be known, but isn't.
    fn check_known(&self, answer: &Answer) -> Result<()> {
        match (&answer.signers, answer.source) {
            _ if !self.is_required() => Ok(()),
            (Ok(_), _) => Ok(()),
            (Err(Error::NotFound(_)), SignerSource::GooglePlay) => Err(self.unknown(None)),
            (Err(Error::NotFound(_)), SignerSource::LocalList) => {
                let reason = "the local list doesn't have it, and asking Google Play is turned off";
                Err(self.unknown(Some(reason.into())))
            }
            // The error alone would sound as if the store that has the package had failed.
            (Err(error), SignerSource::GooglePlay) => Err(self.unknown(Some(format!(
                "the lookup on Google Play failed: {}",
                describe(error)
            )))),
            (Err(error), SignerSource::LocalList) => Err(self.unknown(Some(describe(error)))),
        }
    }
}

/// Asks one lookup after another until one has the app or fails.
async fn ask(lookups: Vec<Arc<dyn SignerLookup>>, package: PackageId) -> Option<Answer> {
    let mut left = lookups.len();
    let mut last = None;
    for lookup in lookups {
        left -= 1;
        let answer = Answer {
            source: lookup.source(),
            signers: lookup.signers(&package).await,
            left,
        };
        let is_last = !matches!(answer.signers, Err(Error::NotFound(_)));
        last = Some(answer);
        if is_last {
            break;
        }
    }
    last
}

/// Whether one of the certificates is among the signers of a package or those that they have replaced.
///
/// Nobody can add the signature of somebody else to a package, nor the proof that somebody else's key
/// was replaced. So one of them is enough, even if others have signed the package too.
fn is_signed_by_one_of(package: &PackageInfo, certificates: &[Checksum]) -> bool {
    let mut signers = package.signers.iter().chain(&package.past_signers);
    signers.any(|signer| certificates.contains(signer))
}
