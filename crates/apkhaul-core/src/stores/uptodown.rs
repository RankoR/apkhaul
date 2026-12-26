//! Uptodown, a third-party store that also has old versions.

mod api;
mod device;
mod installation;
mod search;
mod session;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use async_trait::async_trait;
use reqwest::ClientBuilder;

use crate::config::Config;
use crate::http::HttpClient;
use crate::model::{
    Abi, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo,
    VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{App, Build, Language, find_app};
use installation::Installation;
use search::{Extent, Search};
use session::{Endpoints, Session};

const TRUST_LEVEL: TrustLevel = TrustLevel::ThirdPartyUntrusted;

/// Most builds of a version that are returned. Each one takes a request for its URL.
const MAX_VARIANTS: usize = 48;

/// [Uptodown](https://www.uptodown.com) as a store.
///
/// It says that it scans every file, has editors review it, and compares its signature with that of
/// the original. But nothing shows that from the outside, anyone can register as a developer there, and
/// a file is published despite a warning if the editors take it for a false alarm. Everything is
/// therefore [`TrustLevel::ThirdPartyUntrusted`]. The SHA-256 and the size that the store names for each
/// file show only that the download is what the store has.
///
/// # Access
///
/// The download button of the website needs Cloudflare Turnstile, so the adapter uses the API of the
/// store's app instead. It signs in like the app does, without an account and with a key that is the
/// same in every copy of the app, and it stops working when the store changes the key or turns away
/// the version of the app that the adapter claims to be.
///
/// The store hasn't authorized this, and its
/// [terms of use](https://en.uptodown.com/aboutus/services) of May 2026 forbid it: "it is forbidden to
/// obtain or attempt to obtain the contents of the Platforms or the Services by any means or
/// techniques other than the regular way of use or those expressly authorized by UPTODOWN". They
/// also forbid programs and scripts whose access "is contrary to normal exploitation", reverse
/// engineering of the app, and "any data mining of the contents of the Website or the Application".
/// Using the store is therefore at the user's own risk. Each value logs a warning about that before its
/// first request.
///
/// The store lists files only for a registered device. The adapter registers made-up ones, and only
/// those that the store doesn't know at the moment. It forgets a device after about ten minutes, and its
/// lists sometimes learn late of a new one. The adapter then asks again, as often and as fast as the
/// [`RetryPolicy`] of the client says. If the store still doesn't know the device or refuses it, that is
/// an [`Error::Http`]. After a refusal or two registrations in vain, the adapter doesn't register this
/// device again until the store knows it. To try again, create another value.
///
/// The devices belong to one installation of apkhaul: their identifiers come from a random secret in
/// the cache directory. Otherwise, anyone could register them with another API level or other ABIs, and
/// an older version would then count as the newest. The price is that the store can recognize an
/// installation across its requests. Deleting the cache makes new devices, and without a cache directory
/// or if the secret can't be kept there, each value has its own.
///
/// # Versions
///
/// The newest version is the one with the highest `versionCode`. A version is all builds with the same
/// `versionName`, even if their `versionCode`s differ.
///
/// `list_versions` and a query for all variants can be incomplete, because the store doesn't show its
/// app every file that is on its website:
///
/// - It leaves out files whose ABIs it doesn't know, which are mostly from before 2022. Such a version
///   counts as missing here.
/// - Of several files with the same `versionCode`, it shows a device only one. The adapter gets others
///   with devices for other ABIs and, without an API level in the query, for another level, but not
///   certainly all of them.
///
/// A build whose description is malformed, or whose ABIs are unknown although the query names some, is
/// left out of all variants if there are others. Only a warning in the log tells that.
///
/// `list_versions` also has the versions of apps that `resolve` refuses, because they aren't free or
/// because the store itself doesn't offer them.
///
/// With [`target_sdk`](ResolveQuery::target_sdk), the store leaves out what a device with this API level
/// can't install. From 34 on, that includes builds for very old API levels. A build whose minimum API
/// level is unknown stays. [`region`](ResolveQuery::region) isn't supported, and
/// [`locale`](ResolveQuery::locale) only selects the language of the answers.
///
/// # ABIs
///
/// They are what the store says; nobody looks into the files. The first ABI in the query that any build
/// of the newest version supports decides which build is the best. Without ABIs in the query, it is
/// the one with the highest `versionCode`.
///
/// # Number of requests
///
/// Each list is for one device. `resolve` needs one device for each ABI, or two if the query has no API
/// level. For a certain version, it stops at the first ABI with a build. `list_versions` and a query
/// for all variants need as many, but without ABIs four instead of one. If `resolve` finds nothing, up
/// to two more for each ABI and another two show why.
///
/// # Apps that can't be downloaded
///
/// `resolve` returns [`Error::Unsupported`] for an app that isn't free, and for one that the store
/// itself doesn't offer, for example because it refers to the website of the developer.
///
/// [`RetryPolicy`]: crate::http::RetryPolicy
#[derive(Debug)]
pub struct Uptodown {
    session: Session,
}

impl Uptodown {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = "uptodown";

    /// Sets up the store without a request. `client` is the one that [`HttpClient::for_store`] returns
    /// for `uptodown`; the requests share its limits.
    ///
    /// The secret of the made-up devices is kept in `cache_dir`, for example in [`default_cache_dir`].
    ///
    /// [`default_cache_dir`]: crate::config::default_cache_dir
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the options in `config` can't be applied.
    pub fn new(config: &Config, client: &HttpClient, cache_dir: Option<PathBuf>) -> Result<Self> {
        let installation = Installation::new(cache_dir);
        let builder = ClientBuilder::new();
        Self::build(Endpoints::new()?, builder, config, client, installation)
    }

    fn build(
        endpoints: Endpoints,
        builder: ClientBuilder,
        config: &Config,
        client: &HttpClient,
        installation: Installation,
    ) -> Result<Self> {
        let client = client.without_redirects(builder, config, Self::ID)?;
        Ok(Self {
            session: Session::new(client, endpoints, installation),
        })
    }

    /// Requests the URL of the first build or, for all variants, of each. A malformed one is left out if
    /// there are others.
    async fn variants(
        &self,
        app: &App<'_>,
        mut builds: Vec<Build>,
        query: &ResolveQuery,
        language: &Language,
    ) -> Result<Vec<ReleaseVariant>> {
        if !query.all_variants {
            builds.truncate(1);
        }
        if builds.len() > MAX_VARIANTS {
            return Err(Error::Unsupported(format!(
                "getting more than {MAX_VARIANTS} builds of a version from Uptodown"
            )));
        }
        let mut variants = Vec::new();
        let mut failure = None;
        for build in builds {
            let code = build.version_code;
            match self.variant(app, build, language).await {
                Ok(variant) => variants.push(variant),
                Err(error @ (Error::Parse(_) | Error::Unsupported(_))) => {
                    tracing::warn!(package = %app.package, ?code, %error, "left out a build");
                    failure.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        match failure {
            Some(error) if variants.is_empty() => Err(error),
            _ => Ok(variants),
        }
    }

    async fn variant(
        &self,
        app: &App<'_>,
        build: Build,
        language: &Language,
    ) -> Result<ReleaseVariant> {
        let artifact = app.artifact(&self.session, &build.file?, language).await?;
        Ok(ReleaseVariant {
            version_code: build.version_code,
            abis: build.abis,
            artifacts: vec![artifact],
        })
    }
}

#[async_trait]
impl Store for Uptodown {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TRUST_LEVEL,
            list_versions: true,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<Vec<VersionInfo>> {
        let language = check(query)?;
        let app = find_app(&self.session, app_id, &language).await?;
        let mut search = Search::new(&self.session, &app, query, &language);
        let found = search.find(Extent::All).await?;
        Ok(versions(found.builds, &query.abis))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let language = check(query)?;
        let app = find_app(&self.session, app_id, &language).await?;
        app.check_is_offered()?;
        let extent = if query.all_variants {
            Extent::All
        } else {
            Extent::Best
        };
        let mut search = Search::new(&self.session, &app, query, &language);
        let found = search.find(extent).await?;
        if found.builds.is_empty() {
            return Err(search.why_nothing().await?);
        }
        if query.version == VersionQuery::Latest && found.hides_newest {
            // An older version would be a wrong answer.
            return Err(unclear_version());
        }
        for (version_name, builds) in by_version(found.builds) {
            let is_unknown = builds.iter().any(|build| build.abis.is_empty());
            let builds = matching(builds, &query.abis);
            if builds.is_empty() && is_unknown {
                // As above
                return Err(Error::Unsupported(format!(
                    "finding out the ABIs of {app_id} at Uptodown"
                )));
            }
            if !builds.is_empty() {
                if is_unknown && query.all_variants && !query.abis.is_empty() {
                    tracing::warn!(package = %app_id, "left out a build without known ABIs");
                }
                return Ok(ResolvedRelease {
                    source: Self::ID.into(),
                    package_id: app_id.clone(),
                    version_name,
                    trust_level: TRUST_LEVEL,
                    variants: self.variants(&app, builds, query, &language).await?,
                });
            }
        }
        Err(arch_not_available(app_id, query))
    }
}

/// Refuses what the store can't do, and returns the language to ask it in.
fn check(query: &ResolveQuery) -> Result<Language> {
    if query.region.is_some() {
        return Err(Error::Unsupported("choosing a country at Uptodown".into()));
    }
    Language::of(query.locale.as_deref())
}

/// Builds that run on one of the ABIs, those for the most preferred one first.
fn matching(builds: Vec<Build>, abis: &[Abi]) -> Vec<Build> {
    if abis.is_empty() {
        return builds;
    }
    let mut ranked: Vec<_> = builds
        .into_iter()
        .filter_map(|build| Some((rank(&build, abis)?, build)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, build)| build).collect()
}

/// Place of the first ABI that a build runs on.
fn rank(build: &Build, abis: &[Abi]) -> Option<usize> {
    let runs_on = |abi| build.abis.contains(&Abi::Universal) || build.abis.contains(abi);
    abis.iter().position(runs_on)
}

/// Puts the builds of each version together. They aren't always next to each other, because the
/// `versionCode` of a build can depend on its ABI.
fn by_version(builds: Vec<Build>) -> Vec<(Option<String>, Vec<Build>)> {
    let mut versions: Vec<(Option<String>, Vec<Build>)> = Vec::new();
    let mut places = HashMap::new();
    for build in builds {
        let name = build.version_name.clone();
        // Without a name, only the code tells the versions apart.
        let code = name.is_none().then_some(build.version_code);
        let place = *places.entry((name.clone(), code)).or_insert(versions.len());
        match versions.get_mut(place) {
            Some((_, version)) => version.push(build),
            None => versions.push((name, vec![build])),
        }
    }
    versions
}

/// Versions with a build for one of the ABIs. Those of the same name and code are one.
fn versions(builds: Vec<Build>, abis: &[Abi]) -> Vec<VersionInfo> {
    let mut versions: Vec<(VersionInfo, BTreeSet<Abi>, bool)> = Vec::new();
    let mut places = HashMap::new();
    for build in builds {
        let is_unknown = build.abis.is_empty();
        // The store lists it for a device with the ABI, so it isn't hidden.
        if !abis.is_empty() && !is_unknown && rank(&build, abis).is_none() {
            continue;
        }
        let key = (build.version_name.clone(), build.version_code);
        let place = *places.entry(key).or_insert(versions.len());
        if place == versions.len() {
            let version = VersionInfo {
                version_name: build.version_name,
                version_code: build.version_code,
                abis: Vec::new(),
                trust_level: TRUST_LEVEL,
            };
            versions.push((version, BTreeSet::new(), false));
        }
        if let Some((_, abis, has_unknown)) = versions.get_mut(place) {
            abis.extend(build.abis);
            *has_unknown |= is_unknown;
        }
    }
    let versions = versions.into_iter();
    versions
        .map(|(version, abis, has_unknown)| VersionInfo {
            // An incomplete list would look like a complete one.
            abis: if has_unknown {
                Vec::new()
            } else {
                abis.into_iter().collect()
            },
            ..version
        })
        .collect()
}

fn unclear_version() -> Error {
    Error::Parse("Uptodown doesn't say which version a file is".into())
}

fn arch_not_available(package: &PackageId, query: &ResolveQuery) -> Error {
    Error::ArchNotAvailable {
        package: package.clone(),
        requested: query.abis.clone(),
    }
}
