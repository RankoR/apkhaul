mod checks;
mod files;
mod known_signer;
mod search;
mod signer;
mod versions;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use aws_lc_rs::digest::{SHA256, digest};
use tempfile::TempDir;

use super::{Destination, DownloadReport, PackageRequest, Resolver, ResolverError};
use crate::model::{
    ArtifactKind, Checksum, DownloadArtifact, DownloadUrl, PackageId, ReleaseVariant, ResolveQuery,
    ResolvedRelease, TrustLevel, VersionInfo,
};
use crate::registry::Source;
use crate::signers::SignerLookup;
use crate::store::{Store, StoreCapabilities};
use crate::tests::apk::Apk;
use crate::tests::server::{Reply, Request, Server, client, config};
use crate::{Error, Result};

type Answer<T> = Box<dyn Fn(&ResolveQuery) -> Result<T> + Send + Sync>;

/// A store with answers from a test.
struct Stub {
    id: &'static str,
    max_trust_level: TrustLevel,
    vouches_for_signer: bool,
    release: Answer<ResolvedRelease>,
    asked: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl Store for Stub {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: self.max_trust_level,
            list_versions: false,
            version_name: true,
            version_code: true,
            vouches_for_signer: self.vouches_for_signer,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported("listing versions".into()))
    }

    async fn resolve(&self, _: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        self.asked.lock().unwrap().push(self.id);
        (self.release)(query)
    }
}

fn package() -> PackageId {
    "org.example.app".parse().unwrap()
}

fn request() -> PackageRequest {
    PackageRequest::new(package())
}

fn sha256(content: &[u8]) -> Checksum {
    let digest = digest(&SHA256, content);
    Checksum::Sha256(digest.as_ref().try_into().unwrap())
}

/// What the server answers with, by path.
type Replies = Arc<Mutex<Vec<(String, Box<dyn Fn(&Request) -> Reply + Send + Sync>)>>>;

struct Setup {
    dir: TempDir,
    server: Server,
    replies: Replies,
    sources: Vec<Source>,
    signers: Vec<Arc<dyn SignerLookup>>,
    asked: Arc<Mutex<Vec<&'static str>>>,
}

impl Setup {
    async fn new() -> Self {
        let replies = Replies::default();
        let server = Server::start({
            let replies = Arc::clone(&replies);
            move |_, request| {
                let replies = replies.lock().unwrap();
                let path = request.line.strip_prefix("GET ").unwrap();
                let reply = replies
                    .iter()
                    .rev()
                    .find(|(known, _)| path.starts_with(known));
                reply.unwrap().1(request)
            }
        })
        .await;
        Self {
            dir: tempfile::tempdir().unwrap(),
            server,
            replies,
            sources: Vec::new(),
            signers: Vec::new(),
            asked: Arc::default(),
        }
    }

    /// Changes what the server answers for a path.
    fn reply(&self, path: &str, reply: impl Fn(&Request) -> Reply + Send + Sync + 'static) {
        let mut replies = self.replies.lock().unwrap();
        replies.push((path.to_owned(), Box::new(reply)));
    }

    /// Puts a file on the server and describes it. Its path is `/<name>`.
    fn file(
        &self,
        kind: ArtifactKind,
        name: &str,
        content: impl Into<Vec<u8>>,
    ) -> DownloadArtifact {
        let content = content.into();
        let artifact = DownloadArtifact {
            kind,
            name: Some(name.to_owned()),
            url: DownloadUrl::parse(self.server.url(&format!("/{name}?secret")).as_str()).unwrap(),
            size: Some(content.len() as u64),
            checksums: vec![sha256(&content)],
        };
        self.reply(&format!("/{name}"), move |request| match request.offset() {
            0 => Reply::new(200, content.clone()),
            offset => Reply::rest_of(&content, offset),
        });
        artifact
    }

    fn base(&self, name: &str, apk: &Apk) -> DownloadArtifact {
        self.file(ArtifactKind::Apk, name, apk.build())
    }

    fn split(&self, name: &str, apk: &Apk) -> DownloadArtifact {
        self.file(ArtifactKind::SplitApk, name, apk.build())
    }

    /// Adds a store.
    fn store(
        &mut self,
        id: &'static str,
        release: impl Fn(&ResolveQuery) -> Result<ResolvedRelease> + Send + Sync + 'static,
    ) {
        self.store_with_trust(id, TrustLevel::OfficialStore, release);
    }

    fn store_with_trust(
        &mut self,
        id: &'static str,
        max_trust_level: TrustLevel,
        release: impl Fn(&ResolveQuery) -> Result<ResolvedRelease> + Send + Sync + 'static,
    ) {
        self.add(Stub {
            id,
            max_trust_level,
            vouches_for_signer: false,
            release: Box::new(release),
            asked: Arc::clone(&self.asked),
        });
    }

    fn add(&mut self, store: Stub) {
        let client = client(&config(""));
        self.sources.push(Source::new(Arc::new(store), client));
    }

    /// Adds a store that has version 1.2 with these files.
    fn offer(&mut self, id: &'static str, files: Vec<DownloadArtifact>) {
        self.offer_release(release(id, vec![variant(files)]));
    }

    fn offer_release(&mut self, release: ResolvedRelease) {
        let id: &'static str = String::leak(release.source.clone());
        self.store(id, move |_| Ok(release.clone()));
    }

    /// Adds a store that has the default APK as `<id>.apk`.
    fn offer_app(&mut self, id: &'static str) {
        let file = self.base(&format!("{id}.apk"), &Apk::default());
        self.offer(id, vec![file]);
    }

    fn resolver(&self) -> Resolver {
        let resolver = Resolver::new(self.sources.clone()).unwrap();
        resolver.with_signer_lookups(self.signers.clone())
    }

    /// Downloads to `<source>/<name>`.
    async fn download(&self, request: &PackageRequest) -> Result<DownloadReport, ResolverError> {
        let dir = self.dir.path();
        let destination = by_source(dir);
        self.resolver().download(request, &*destination, None).await
    }

    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    /// Files and empty directories below the directory of the test.
    fn tree(&self) -> Vec<String> {
        tree(self.dir.path())
    }

    fn asked(&self) -> Vec<&'static str> {
        self.asked.lock().unwrap().clone()
    }
}

fn by_source(dir: &Path) -> Box<Destination<'_>> {
    Box::new(|release, _, file| {
        let name = file.name.as_ref().unwrap();
        Ok(dir.join(&release.source).join(name))
    })
}

fn tree(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            let inside = tree(&entry.path());
            if inside.is_empty() {
                found.push(format!("{name}/"));
            }
            found.extend(inside.iter().map(|inside| format!("{name}/{inside}")));
        } else {
            found.push(name);
        }
    }
    found.sort();
    found
}

fn variant(artifacts: Vec<DownloadArtifact>) -> ReleaseVariant {
    ReleaseVariant {
        version_code: Some(7),
        abis: Vec::new(),
        artifacts,
    }
}

fn release(source: &str, variants: Vec<ReleaseVariant>) -> ResolvedRelease {
    ResolvedRelease {
        source: source.to_owned(),
        package_id: package(),
        version_name: Some("1.2".into()),
        trust_level: TrustLevel::OfficialStore,
        variants,
    }
}

fn not_found() -> Error {
    Error::NotFound(package())
}

fn http_error() -> Error {
    Error::Http {
        status: Some(500),
        message: "the server is on fire".into(),
        source: None,
    }
}
