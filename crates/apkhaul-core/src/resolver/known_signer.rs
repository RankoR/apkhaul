use std::sync::Arc;

use serde::Serialize;
use tokio::task::JoinSet;

use super::signer::names;
use super::{DownloadedVariant, PackageRequest};
use crate::archive::PackageInfo;
use crate::error::describe;
use crate::model::Checksum;
use crate::signers::SignerLookup;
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
    Match,
    /// Google Play shows another one, and the request accepts that.
    Mismatch {
        /// The certificates that Google Play shows.
        known: Vec<Checksum>,
    },
    /// Google Play doesn't have the app.
    NotListed,
    /// Google Play couldn't be asked, or its answer can't be read.
    LookupFailed {
        /// What happened.
        error: Error,
    },
    /// The lookup is turned off.
    Off,
}

/// The signers that Google Play shows for the requested package. All stores of a search share it.
pub(super) struct KnownSigners<'a> {
    request: &'a PackageRequest,
    lookup: Option<&'a Arc<dyn SignerLookup>>,
    /// The lookup, while it runs. It ends with the search.
    task: JoinSet<Result<Vec<Checksum>>>,
    answer: Option<Result<Vec<Checksum>>>,
}

impl<'a> KnownSigners<'a> {
    pub(super) fn new(
        request: &'a PackageRequest,
        lookup: Option<&'a Arc<dyn SignerLookup>>,
    ) -> Self {
        Self {
            request,
            lookup,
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
        self.start();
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
        let answer = self.take_answer().await;
        self.check_known(&answer)?;
        let known = match answer {
            Ok(known) => known,
            Err(Error::NotFound(_)) => return Ok(SignerCheck::NotListed),
            Err(error) => return Ok(SignerCheck::LookupFailed { error }),
        };
        let mut packages = variants.iter().map(|variant| &variant.package);
        let Some(other) = packages.find(|package| !is_signed_by_one_of(package, &known)) else {
            return Ok(SignerCheck::Match);
        };
        if self.request.signer_policy == SignerPolicy::AcceptAny {
            return Ok(SignerCheck::Mismatch { known });
        }
        let shown: Vec<_> = known.iter().map(ToString::to_string).collect();
        let error = Error::SignatureMismatch(format!(
            "it is signed by {}, but Google Play shows {}",
            names(&other.signers),
            shown.join(" or ")
        ));
        // The next store needs it too.
        self.answer = Some(Ok(known));
        Err(error)
    }

    /// The result, if it doesn't depend on Google Play. It is an error if it should, but nobody can be asked.
    fn without_lookup(&self, store: StoreCapabilities) -> Result<Option<SignerCheck>> {
        if self.request.signers.is_some() {
            Ok(Some(SignerCheck::Expected))
        } else if store.vouches_for_signer {
            Ok(Some(SignerCheck::Vouched))
        } else if self.lookup.is_some() {
            Ok(None)
        } else if self.is_required() {
            Err(self.unknown(Some("asking Google Play for it is turned off".into())))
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

    fn start(&mut self) {
        if let Some(lookup) = self.lookup
            && self.answer.is_none()
            && self.task.is_empty()
        {
            let (lookup, package) = (Arc::clone(lookup), self.request.package_id.clone());
            self.task
                .spawn(async move { lookup.signers(&package).await });
        }
    }

    /// Waits for the answer. Whoever needs it again has to put it back.
    async fn take_answer(&mut self) -> Result<Vec<Checksum>> {
        self.start();
        if let Some(answer) = self.answer.take() {
            return answer;
        }
        let answer = self.task.join_next().await.and_then(Result::ok);
        // The message of a panic isn't repeated, because it can have a part of the answer.
        answer.unwrap_or_else(|| {
            let what = "a bug in apkhaul made the lookup of the signer fail";
            Err(Error::Parse(what.into()))
        })
    }

    /// Fails if the signer has to be known, but isn't.
    fn check_known(&self, answer: &Result<Vec<Checksum>>) -> Result<()> {
        match answer {
            Err(Error::NotFound(_)) if self.is_required() => Err(self.unknown(None)),
            Err(error) if self.is_required() => Err(self.unknown(Some(describe(error)))),
            _ => Ok(()),
        }
    }
}

/// Whether one of the certificates is among the signers of a package or those that they have replaced.
///
/// Nobody can add the signature of somebody else to a package, nor the proof that somebody else's key
/// was replaced. So one of them is enough, even if others have signed the package too.
fn is_signed_by_one_of(package: &PackageInfo, certificates: &[Checksum]) -> bool {
    let mut signers = package.signers.iter().chain(&package.past_signers);
    signers.any(|signer| certificates.contains(signer))
}
