use super::{Offer, has_devices};
use crate::archive::remote_abis;
use crate::http::HttpClient;
use crate::model::{Abi, DownloadArtifact, PackageId, ReleaseVariant, ResolveQuery};
use crate::{Error, Result};

/// Most files that are looked into for one query. An APK takes one or two requests, and an XAPK up to
/// about 50, each with a redirect to another server. The largest apps have about 30 builds of a
/// version.
const MAX_INSPECTED: usize = 48;

/// Chooses the builds that fit a query and counts what it takes.
pub(super) struct Selection<'a> {
    client: &'a HttpClient,
    query: &'a ResolveQuery,
    inspected: usize,
    /// Whether a build was passed over although it may have a requested ABI.
    is_uncertain: bool,
}

impl<'a> Selection<'a> {
    pub(super) const fn new(client: &'a HttpClient, query: &'a ResolveQuery) -> Self {
        Self {
            client,
            query,
            inspected: 0,
            is_uncertain: false,
        }
    }

    /// Builds of one version that fit, the best one first.
    pub(super) async fn choose(&mut self, mut offers: Vec<Offer>) -> Result<Vec<ReleaseVariant>> {
        // This order also keeps the number of files to look into low.
        offers.sort_by_key(|offer| offer.preference);
        let wanted = if self.query.all_variants {
            usize::MAX
        } else {
            1
        };
        if self.query.abis.is_empty() {
            let offers = offers.into_iter().take(wanted);
            return offers
                .map(|Offer { build, .. }| {
                    Ok(variant(build.version_code, Vec::new(), build.artifact?))
                })
                .collect();
        }
        let mut variants = self.matching(offers).await?;
        variants.truncate(wanted);
        Ok(variants)
    }

    /// Looks into the files. Builds that are known to match come first, then those for which only the
    /// store says so.
    async fn matching(&mut self, offers: Vec<Offer>) -> Result<Vec<ReleaseVariant>> {
        let requested = &self.query.abis;
        let mut verified = Vec::new();
        let mut unverified = Vec::new();
        for offer in offers {
            // The store offers this build and the rest for none of the more preferred ABIs.
            let is_best = |(rank, _): &(usize, _)| *rank <= offer.preference;
            if !self.query.all_variants && verified.iter().any(is_best) {
                break;
            }
            if self.inspected == MAX_INSPECTED {
                return Err(Error::Unsupported(format!(
                    "looking for an ABI in more than {MAX_INSPECTED} files at APKPure"
                )));
            }
            self.inspected += 1;
            let code = offer.build.version_code;
            let artifact = offer.build.artifact?;
            match remote_abis(self.client, &artifact.url).await {
                Ok(Some(abis)) => {
                    if let Some(rank) = requested.iter().position(|abi| abis.supports(*abi)) {
                        verified.push((rank, variant(code, abis.into(), artifact)));
                    }
                }
                Ok(None) if is_selected(&offer.devices, requested) => {
                    unverified.push(variant(code, Vec::new(), artifact));
                }
                Ok(None) | Err(Error::Unsupported(_)) => {
                    tracing::debug!(code, "can't tell the ABIs of a build");
                    self.is_uncertain = true;
                }
                Err(error) => return Err(error),
            }
        }
        verified.sort_by_key(|(rank, _)| *rank);
        let verified = verified.into_iter().map(|(_, variant)| variant);
        Ok(verified.chain(unverified).collect())
    }

    /// Why no version has a build that fits.
    pub(super) fn failure(&self, app_id: &PackageId) -> Error {
        if self.is_uncertain {
            return Error::Unsupported(format!(
                "finding out the ABIs of every build of {app_id} at APKPure"
            ));
        }
        Error::ArchNotAvailable {
            package: app_id.clone(),
            requested: self.query.abis.clone(),
        }
    }
}

/// Whether the store itself selected a build for a device with one of the ABIs.
fn is_selected(devices: &[Abi], abis: &[Abi]) -> bool {
    let mut devices = devices.iter().filter(|device| has_devices(**device));
    devices.any(|device| abis.contains(device))
}

fn variant(version_code: i64, abis: Vec<Abi>, artifact: DownloadArtifact) -> ReleaseVariant {
    ReleaseVariant {
        version_code: Some(version_code),
        abis,
        artifacts: vec![artifact],
    }
}
