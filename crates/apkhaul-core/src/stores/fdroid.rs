//! F-Droid and other repositories in its format.
//!
//! A repository publishes an index of all its packages in a signed JAR. The signature has to be from
//! the key of the [`Repository`], and the index has SHA-256 of every APK, so neither the server nor
//! a mirror can replace anything.

mod cache;
mod index;
mod repository;
mod select;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use reqwest::header::{ETAG, HeaderValue, IF_NONE_MATCH};
use reqwest::{Method, StatusCode};
use tokio::sync::OnceCell;

use crate::archive::read_signed_jar;
use crate::error::describe;
use crate::http::HttpClient;
use crate::json;
use crate::model::{
    ArtifactKind, DownloadArtifact, DownloadUrl, PackageId, ReleaseVariant, ResolveQuery,
    ResolvedRelease, TrustLevel, VersionInfo,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use cache::Cache;
use index::{Build, Entry, Index, IndexV1, Signed};

pub use repository::Repository;

/// Longest JAR. The one with the old index of f-droid.org has 19 MB.
const MAX_JAR: usize = 128 << 20;
/// Longest index. The one of f-droid.org has 80 MB.
const MAX_INDEX: u64 = 512 << 20;

/// A repository as a store.
///
/// The index is requested when it is needed for the first time and then stays in memory. To see
/// later changes of the repository, create another value.
#[derive(Debug)]
pub struct FDroid {
    repository: Repository,
    client: HttpClient,
    cache_dir: Option<PathBuf>,
    index: OnceCell<(DownloadUrl, Index)>,
}

/// A JAR that isn't in the cache yet, and its `ETag`.
type NewJar = (Option<HeaderValue>, Arc<Vec<u8>>);

/// Content of a signed JAR.
struct Loaded<T> {
    content: T,
    /// `None` if the content comes from the cache.
    new: Option<NewJar>,
    /// Whether the address has an older one than the cache.
    is_behind: bool,
}

/// An index and whether the address that it is for has an older one.
struct Found {
    index: Index,
    is_behind: bool,
}

/// An old index has a valid signature too, but hides updates.
fn is_newer(cached: &impl Signed, received: &impl Signed) -> bool {
    cached.timestamp() > received.timestamp()
}

impl FDroid {
    /// Sets up the store without a request.
    ///
    /// The index is kept in `cache_dir`, for example in [`default_cache_dir`], so that it is only
    /// downloaded again when it has changed. What comes from there is verified like a download.
    ///
    /// [`default_cache_dir`]: crate::config::default_cache_dir
    #[must_use]
    pub const fn new(
        repository: Repository,
        client: HttpClient,
        cache_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            repository,
            client,
            cache_dir,
            index: OnceCell::const_new(),
        }
    }

    /// The builds of a package, the newest first, and the address to download them from.
    async fn builds(&self, app_id: &PackageId) -> Result<(&DownloadUrl, &[Build])> {
        let (address, index) = self.index.get_or_try_init(|| self.load()).await?;
        let builds = index.builds(app_id.as_str());
        let builds = builds.ok_or_else(|| Error::NotFound(app_id.clone()))?;
        Ok((address, builds))
    }

    /// Gets the index from the first address that has a valid one.
    ///
    /// An address that is behind the cache may not have the new APKs yet, so it is only used if no
    /// other one is current.
    async fn load(&self) -> Result<(DownloadUrl, Index)> {
        let (url, mirrors) = self.repository.addresses();
        let mut best = self.load_from(url).await.map(|found| (url, found));
        for mirror in mirrors {
            let problem = match &best {
                Ok((_, found)) if !found.is_behind => break,
                Ok(_) => "it has an older index".to_owned(),
                Err(error) => describe(error),
            };
            match self.load_from(mirror).await {
                Ok(found) if best.is_err() || !found.is_behind => {
                    tracing::warn!(repository = self.id(), %mirror, error = problem, "using a mirror");
                    best = Ok((mirror, found));
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(repository = self.id(), %mirror, error = describe(&error), "a mirror failed too");
                }
            }
        }
        best.map(|(address, found)| (address.clone(), found.index))
    }

    async fn load_from(&self, address: &DownloadUrl) -> Result<Found> {
        // The mirrors share it, so that none of them can go back to an older index.
        let (url, _) = self.repository.addresses();
        let key = self.repository.fingerprint();
        let cache = Cache::new(self.cache_dir.as_deref(), url, key);
        match self.signed::<Entry>(&cache, address).await {
            Ok(entry) => {
                let old_format = self.cached::<IndexV1>(&cache).await;
                if let Some((_, newer)) =
                    old_format.filter(|(_, index)| is_newer(index, &entry.content))
                {
                    self.warn_about_old_index(address);
                    return Ok(Found {
                        index: blocking(move || newer.try_into()).await?,
                        is_behind: true,
                    });
                }
                let index = self.index_of(&cache, address, &entry.content).await?;
                // Not earlier: an address that has only half of an update would otherwise make the
                // complete older index of a mirror useless.
                if keep::<Entry>(&cache, entry.new).await {
                    // From now on, the entry shows what is older, and reading this takes long.
                    cache.remove(IndexV1::JAR).await;
                }
                Ok(Found {
                    index,
                    is_behind: entry.is_behind,
                })
            }
            // Old repositories only have the first format.
            Err(Error::Http {
                status: Some(404 | 410),
                ..
            }) => {
                let index = self.signed::<IndexV1>(&cache, address).await?;
                let entry = self.cached::<Entry>(&cache).await;
                if let Some((_, newer)) = entry.filter(|(_, entry)| is_newer(entry, &index.content))
                {
                    self.warn_about_old_index(address);
                    let index = self.index_of(&cache, address, &newer).await?;
                    return Ok(Found {
                        index,
                        is_behind: true,
                    });
                }
                let Loaded {
                    content,
                    new,
                    is_behind,
                } = index;
                let index = blocking(move || content.try_into()).await?;
                // Not earlier, for the same reason.
                keep::<IndexV1>(&cache, new).await;
                Ok(Found { index, is_behind })
            }
            Err(error) => Err(error),
        }
    }

    /// Reads a signed JAR from the cache, with the `ETag` if there is one.
    async fn cached<T: Signed>(&self, cache: &Cache) -> Option<(Option<HeaderValue>, T)> {
        let (etag, jar) = cache.read_jar(T::JAR).await?;
        match self.verify(jar).await {
            Ok(content) => Some((etag, content)),
            Err(error) => {
                tracing::debug!(file = T::JAR, error = describe(&error), "useless cache");
                None
            }
        }
    }

    /// Gets a signed JAR and reads the file in it, unless the cached one is still current.
    async fn signed<T: Signed>(&self, cache: &Cache, address: &DownloadUrl) -> Result<Loaded<T>> {
        let cached = self.cached::<T>(cache).await;
        let url = index::file_url(address, T::JAR)?;
        let mut request = self.client.request(Method::GET, url.expose().clone());
        if let Some((Some(etag), _)) = &cached {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = self.client.fetch(request, MAX_JAR).await;
        let response = response.map_err(|error| self.repository.explain(address, error))?;
        match (response.status, cached) {
            (StatusCode::NOT_MODIFIED, Some((_, content))) => Ok(Loaded {
                content,
                new: None,
                is_behind: false,
            }),
            (StatusCode::OK, cached) => {
                let jar = Arc::new(response.body);
                let content = self.verify::<T>(Arc::clone(&jar)).await?;
                if let Some((_, newer)) = cached.filter(|(_, cached)| is_newer(cached, &content)) {
                    self.warn_about_old_index(address);
                    return Ok(Loaded {
                        content: newer,
                        new: None,
                        is_behind: true,
                    });
                }
                let etag = response.headers.get(ETAG).cloned();
                Ok(Loaded {
                    content,
                    new: Some((etag, jar)),
                    is_behind: false,
                })
            }
            (status, _) => Err(Error::Http {
                status: Some(status.as_u16()),
                message: format!("{address} answered {status} to a request for the index"),
                source: None,
            }),
        }
    }

    fn warn_about_old_index(&self, address: &DownloadUrl) {
        tracing::warn!(repository = self.id(), %address, "got an older index than before, ignoring it");
    }

    /// Checks who signed the JAR and reads the file in it.
    async fn verify<T: Signed>(&self, jar: Arc<Vec<u8>>) -> Result<T> {
        let key = self.repository.fingerprint();
        blocking(move || {
            let content = read_signed_jar(T::JAR, jar, key, T::FILE, MAX_INDEX)?;
            json::parse(T::FILE, &content)
        })
        .await
    }

    /// Gets the index that a signed entry describes.
    async fn index_of(&self, cache: &Cache, address: &DownloadUrl, entry: &Entry) -> Result<Index> {
        let file = entry.index.clone();
        let limit = usize::try_from(file.size).ok();
        let limit = limit.filter(|_| file.size <= MAX_INDEX).ok_or_else(|| {
            Error::Unsupported(format!(
                "an F-Droid index with a size of {} bytes",
                file.size
            ))
        })?;
        if let Some(content) = cache.read_index().await {
            let file = file.clone();
            if let Ok(index) = blocking(move || Index::parse_v2(&content, &file)).await {
                return Ok(index);
            }
        }

        let url = index::file_url(address, &file.name)?;
        let request = self.client.request(Method::GET, url.expose().clone());
        let response = self.client.fetch(request, limit).await;
        let content = response
            .map_err(|error| self.repository.explain(address, error))?
            .body;
        let (content, index) = blocking(move || {
            let index = Index::parse_v2(&content, &file)?;
            Ok((content, index))
        })
        .await?;
        cache.write_index(content).await;
        Ok(index)
    }
}

#[async_trait]
impl Store for FDroid {
    fn id(&self) -> &str {
        self.repository.id()
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TrustLevel::VerifiedOfficial,
            list_versions: true,
            version_name: true,
            version_code: true,
            vouches_for_signer: true,
        }
    }

    /// Lists the versions that match the query.
    ///
    /// The locale and the region don't matter, because the packages are the same for everyone.
    async fn list_versions(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<Vec<VersionInfo>> {
        let (_, builds) = self.builds(app_id).await?;
        let versions = select::matching(builds, query).map(|build| VersionInfo {
            version_name: build.version_name.clone(),
            version_code: Some(build.version_code),
            abis: build.abis.clone(),
            trust_level: TrustLevel::VerifiedOfficial,
        });
        let mut versions: Vec<_> = versions.collect();
        // The same version may come from the developer and from the repository.
        versions.dedup();
        Ok(versions)
    }

    /// Finds the matching build with the highest `versionCode`. If the same version has builds for
    /// several of the requested ABIs, the preferred one wins.
    ///
    /// The latest version is the one that F-Droid's own client offers to those who don't have the app
    /// yet. That leaves out builds that the repository marks as a beta, and those from another signer
    /// than the suggested one. To get such a build, request its version. The suggested signer then
    /// only decides between builds with the same `versionCode`.
    ///
    /// There is one difference: if an index in the old format doesn't say which version it suggests,
    /// the client offers none, and this takes the newest one from the suggested signer.
    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let (address, builds) = self.builds(app_id).await?;
        let builds = select::best(app_id, builds, query)?;
        let variants = builds.iter().map(|build| {
            let url = index::file_url(address, &build.file.name)?;
            if !build.file.name.to_ascii_lowercase().ends_with(".apk") {
                return Err(Error::Unsupported(format!(
                    "a package that isn't an APK: {:?}",
                    build.file.name
                )));
            }
            Ok(ReleaseVariant {
                version_code: Some(build.version_code),
                abis: build.abis.clone(),
                artifacts: vec![DownloadArtifact {
                    kind: ArtifactKind::Apk,
                    name: Some(build.file.name.trim_start_matches('/').to_owned()),
                    url,
                    size: Some(build.file.size),
                    checksums: vec![build.file.sha256],
                }],
            })
        });
        Ok(ResolvedRelease {
            source: self.id().to_owned(),
            package_id: app_id.clone(),
            version_name: builds.first().and_then(|build| build.version_name.clone()),
            trust_level: TrustLevel::VerifiedOfficial,
            variants: variants.collect::<Result<_>>()?,
        })
    }
}

/// Puts a JAR into the cache, unless it is from there. Returns whether it is there now.
async fn keep<T: Signed>(cache: &Cache, new: Option<NewJar>) -> bool {
    match new {
        Some((etag, jar)) => cache.write_jar(T::JAR, etag.as_ref(), jar).await,
        None => true,
    }
}

/// Runs work that would keep other tasks waiting. An index takes up to a second.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let result = tokio::task::spawn_blocking(work).await;
    result.map_err(|error| Error::Io {
        context: "reading the index was aborted".into(),
        source: error.into(),
    })?
}
