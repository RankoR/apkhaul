mod repository;
mod select;
mod signing;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{FDroid, Repository};
use crate::model::{
    Abi, ArtifactKind, Checksum, DownloadUrl, PackageId, ResolveQuery, ResolvedRelease, TrustLevel,
    VersionQuery,
};
use crate::store::Store;
use crate::tests::apk::{Jar, Key, P256};
use crate::tests::server::{Reply, Request, Server, client, config};
use crate::tests::zip::Zip;
use crate::{Error, Result};

/// The files of a repository by name.
#[derive(Clone, Default)]
struct Files(Vec<(&'static str, Vec<u8>)>);

impl Files {
    /// A repository with an index in the second format.
    fn v2(timestamp: u64, packages: &Value) -> Self {
        let index = json!({"repo": {"timestamp": timestamp}, "packages": packages});
        let index = index.to_string().into_bytes();
        let entry = json!({
            "timestamp": timestamp,
            "version": 20002,
            "index": {
                "name": "/index-v2.json",
                "sha256": sha256(&index),
                "size": index.len(),
                "numPackages": 1,
            },
            "diffs": {},
        });
        Self::default()
            .with("entry.jar", signed("entry.json", &entry, &[&P256]))
            .with("index-v2.json", index)
    }

    /// A repository that has only an index in the first format.
    fn v1(timestamp: u64, packages: &Value) -> Self {
        Self::v1_with_apps(timestamp, &json!([]), packages)
    }

    fn v1_with_apps(timestamp: u64, apps: &Value, packages: &Value) -> Self {
        let index = json!({
            "repo": {"timestamp": timestamp, "version": 20002},
            "requests": {"install": [], "uninstall": []},
            "apps": apps,
            "packages": packages,
        });
        Self::default().with("index-v1.jar", signed("index-v1.json", &index, &[&P256]))
    }

    fn with(mut self, name: &'static str, content: Vec<u8>) -> Self {
        self.0.retain(|(other, _)| *other != name);
        self.0.push((name, content));
        self
    }

    /// Answers like a web server that uses the checksum as the `ETag`.
    fn answer(&self, request: &Request) -> Reply {
        let name = requested(request);
        let Some((_, content)) = self.0.iter().find(|(other, _)| *other == name) else {
            return Reply::new(404, "nothing here");
        };
        let etag = format!("\"{}\"", sha256(content));
        if request.header("if-none-match") == Some(&etag) {
            return Reply::without_length(304, "").with("etag", etag);
        }
        Reply::new(200, content.clone()).with("etag", etag)
    }
}

/// Name of the requested file.
fn requested(request: &Request) -> &str {
    request.line.strip_prefix("GET /fdroid/repo/").unwrap()
}

/// A server with files that a test can replace.
struct Repo {
    server: Server,
    files: Arc<Mutex<Files>>,
}

impl Repo {
    async fn start(files: Files) -> Self {
        let files = Arc::new(Mutex::new(files));
        let server = Server::start({
            let files = Arc::clone(&files);
            move |_, request| files.lock().unwrap().answer(request)
        })
        .await;
        Self { server, files }
    }

    fn replace(&self, files: Files) {
        *self.files.lock().unwrap() = files;
    }

    /// The names of the files that were requested so far.
    fn requested(&self) -> Vec<String> {
        let requests = self.server.requests();
        requests.iter().map(|r| requested(r).to_owned()).collect()
    }

    fn store(&self, cache: Option<&Path>) -> FDroid {
        store(&[&self.server], cache)
    }
}

/// The repository at the first server with the others as mirrors.
fn store(servers: &[&Server], cache: Option<&Path>) -> FDroid {
    let mut urls = servers.iter().map(|server| address(server));
    let repository = Repository::new("test", urls.next().unwrap(), &fingerprint(&P256)).unwrap();
    let repository = repository.with_mirrors(urls.collect()).unwrap();
    FDroid::new(repository, client(&config("")), cache.map(Path::to_owned))
}

fn address(server: &Server) -> DownloadUrl {
    DownloadUrl::parse(server.url("/fdroid/repo").as_str()).unwrap()
}

fn sha256(data: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn fingerprint(key: &Key) -> String {
    key.sha256().to_string().replace("sha256:", "")
}

/// A JAR with one file and its signature.
fn signed(name: &str, content: &Value, keys: &[&Key]) -> Vec<u8> {
    let content = content.to_string();
    let zip = Zip::new().deflated(name, &content);
    Jar::new(&[(name, content.as_bytes())])
        .sign(zip, keys)
        .build()
}

/// A version in the second format. The checksum is made up from the code.
fn version(code: i64, name: &str, nativecode: Value) -> Value {
    json!({
        "added": 1_700_000_000_000_u64,
        "file": {"name": format!("/app_{code}.apk"), "sha256": format!("{code:064x}"), "size": code},
        "manifest": {
            "versionName": name,
            "versionCode": code,
            "usesSdk": {"minSdkVersion": 21, "targetSdkVersion": 35},
            "nativecode": nativecode,
        },
    })
}

fn package(versions: &[Value]) -> Value {
    let versions = versions.iter().enumerate();
    let versions: serde_json::Map<_, _> = versions
        .map(|(number, version)| (number.to_string(), version.clone()))
        .collect();
    json!({"org.example.app": {"metadata": {"name": {"en-US": "App"}}, "versions": versions}})
}

fn sample() -> Value {
    package(&[
        version(10, "1.0", json!([])),
        version(21, "2.0", json!(["armeabi-v7a"])),
        version(22, "2.0", json!(["arm64-v8a"])),
    ])
}

fn app() -> PackageId {
    PackageId::new("org.example.app").unwrap()
}

async fn latest(store: &FDroid) -> Result<ResolvedRelease> {
    store.resolve(&app(), &ResolveQuery::default()).await
}

/// `versionCode` of the newest version, to see which index is in use.
async fn latest_code(store: &FDroid) -> i64 {
    latest(store).await.unwrap().variants[0]
        .version_code
        .unwrap()
}

#[tokio::test]
async fn index_v2_is_read() {
    let repo = Repo::start(Files::v2(1, &sample())).await;
    let store = repo.store(None);
    assert_eq!(store.id(), "test");

    let versions = store.list_versions(&app(), &ResolveQuery::default()).await;
    let versions = versions.unwrap();
    let found: Vec<_> = versions
        .iter()
        .map(|v| {
            (
                v.version_name.as_deref().unwrap(),
                v.version_code.unwrap(),
                &*v.abis,
            )
        })
        .collect();
    let expected: [(_, _, &[_]); 3] = [
        ("2.0", 22, &[Abi::Arm64V8a]),
        ("2.0", 21, &[Abi::ArmeabiV7a]),
        ("1.0", 10, &[Abi::Universal]),
    ];
    assert_eq!(found, expected);
    let trust = store.capabilities().max_trust_level;
    assert_eq!(trust, TrustLevel::VerifiedOfficial);
    assert!(versions.iter().all(|version| version.trust_level == trust));

    let release = latest(&store).await.unwrap();
    assert_eq!(release.source, "test");
    assert_eq!(release.package_id, app());
    assert_eq!(release.version_name.as_deref(), Some("2.0"));
    assert_eq!(release.trust_level, trust);
    let [variant] = &*release.variants else {
        panic!("expected one variant, got {release:?}");
    };
    assert_eq!(variant.version_code, Some(22));
    assert_eq!(variant.abis, [Abi::Arm64V8a]);
    let [apk] = &*variant.artifacts else {
        panic!("expected one file, got {variant:?}");
    };
    assert_eq!(apk.kind, ArtifactKind::Apk);
    assert_eq!(apk.name.as_deref(), Some("app_22.apk"));
    assert_eq!(
        *apk.url.expose(),
        repo.server.url("/fdroid/repo/app_22.apk")
    );
    assert_eq!(apk.size, Some(22));
    let mut digest = [0; 32];
    digest[31] = 22;
    assert_eq!(apk.checksums, [Checksum::Sha256(digest)]);

    // One index serves all queries.
    assert_eq!(repo.requested(), ["entry.jar", "index-v2.json"]);
}

#[tokio::test]
async fn index_v1_is_used_if_there_is_no_other() {
    let packages = json!({"org.example.app": [
        {
            "apkName": "app_22_bb.apk", "hash": "17".repeat(32), "hashType": "sha256", "size": 23,
            "versionCode": 22, "versionName": "2.0", "nativecode": ["arm64-v8a"], "signer": "bb",
        },
        {
            "apkName": "app_10.apk", "hash": "0a".repeat(32), "hashType": "sha256", "size": 10,
            "versionCode": 10, "versionName": "1.0", "minSdkVersion": 21, "signer": "aa",
        },
        {
            "apkName": "app_22.apk", "hash": "16".repeat(32), "hashType": "sha256", "size": 22,
            "versionCode": 22, "versionName": "2.0", "nativecode": ["arm64-v8a"], "signer": "aa",
            "minSdkVersion": 30, "maxSdkVersion": 33,
        },
    ]});
    let repo = Repo::start(Files::v1(1, &packages)).await;
    let store = repo.store(None);

    let release = latest(&store).await.unwrap();
    assert_eq!(release.version_name.as_deref(), Some("2.0"));
    let variant = &release.variants[0];
    assert_eq!(variant.version_code, Some(22));
    assert_eq!(variant.abis, [Abi::Arm64V8a]);
    let apk = &variant.artifacts[0];
    // The name of the other build with this version comes first in the alphabet.
    assert_eq!(apk.name.as_deref(), Some("app_22_bb.apk"));
    assert_eq!(apk.size, Some(23));
    assert_eq!(apk.checksums, [Checksum::Sha256([0x17; 32])]);

    let query = ResolveQuery {
        version: VersionQuery::VersionName("1.0".into()),
        ..ResolveQuery::default()
    };
    let old = store.resolve(&app(), &query).await.unwrap();
    assert_eq!(old.variants[0].abis, [Abi::Universal]);
    for (sdk, versions, builds) in [
        (20, 1, 1),
        (21, 2, 1),
        (29, 2, 1),
        (30, 2, 2),
        (33, 2, 2),
        (34, 2, 1),
    ] {
        let query = ResolveQuery {
            target_sdk: Some(sdk),
            all_variants: true,
            ..ResolveQuery::default()
        };
        let found = store.list_versions(&app(), &query).await.unwrap();
        assert_eq!(found.len(), versions, "API level {sdk}");
        let query = ResolveQuery {
            version: VersionQuery::VersionName("2.0".into()),
            ..query
        };
        let found = store.resolve(&app(), &query).await.unwrap();
        assert_eq!(found.variants.len(), builds, "API level {sdk}");
        let best = found.variants[0].artifacts[0].name.as_deref();
        assert_eq!(best, Some("app_22_bb.apk"), "API level {sdk}");
    }
    assert_eq!(repo.requested(), ["entry.jar", "index-v1.jar"]);
}

#[tokio::test]
async fn unknown_package_is_not_found() {
    let empty = json!({"org.example.app": {"metadata": {}, "versions": {}}});
    for packages in [json!({}), empty] {
        let repo = Repo::start(Files::v2(1, &packages)).await;
        let store = repo.store(None);
        let error = latest(&store).await.unwrap_err();
        assert!(
            matches!(&error, Error::NotFound(id) if *id == app()),
            "{error:?}"
        );
        let error = store.list_versions(&app(), &ResolveQuery::default()).await;
        assert!(matches!(error, Err(Error::NotFound(_))));
    }
}

#[tokio::test]
async fn failure_of_the_repository_is_not_a_missing_package() {
    for status in [403, 404, 410] {
        let server = Server::start(move |_, _| Reply::new(status, "no")).await;
        let error = latest(&store(&[&server], None)).await.unwrap_err();
        assert!(
            matches!(error, Error::Http { status: Some(s), .. } if s == status),
            "{error:?}"
        );
        // Only a missing file tells that the repository is an old one.
        let requests = if status == 403 { 1 } else { 2 };
        assert_eq!(server.requests().len(), requests);
    }

    let server = Server::start(|_, _| Reply::new(403, "").with("cf-mitigated", "challenge")).await;
    let error = latest(&store(&[&server], None)).await.unwrap_err();
    assert!(matches!(error, Error::BlockedByAntiBot), "{error:?}");

    let server = Server::start(|_, _| Reply::new(200, "<html>Welcome</html>")).await;
    let error = latest(&store(&[&server], None)).await.unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");

    let server = Server::start(|_, _| Reply::without_length(304, "")).await;
    let error = latest(&store(&[&server], None)).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::Http {
                status: Some(304),
                ..
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn added_repository_may_need_an_account() {
    let entry = Files::v2(1, &json!({})).0.remove(0).1;
    // The answer to the first request, and that to the second one for the index.
    for replies in [[401, 401], [200, 401]] {
        let entry = entry.clone();
        let server = Server::start(move |number, _| match replies[number] {
            200 => Reply::new(200, entry.clone()),
            status => Reply::new(status, "hunter2"),
        })
        .await;

        let error = latest(&store(&[&server], None)).await.unwrap_err();

        assert!(matches!(error, Error::AuthRequired(_)), "{error:?}");
        assert!(error.to_string().contains("test"), "{error}");
    }
}

#[tokio::test]
async fn unchanged_index_comes_from_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    // The directory doesn't exist yet.
    let cache = dir.path().join("cache");
    let v1 = json!({"org.example.app": [{
        "apkName": "a.apk", "hash": "00".repeat(32), "hashType": "sha256", "size": 1,
        "versionCode": 22,
    }]});
    let cases = [
        (
            Files::v2(1, &sample()),
            vec!["entry.jar", "index-v2.json"],
            vec!["entry.jar"],
        ),
        (
            Files::v1(1, &v1),
            vec!["entry.jar", "index-v1.jar"],
            vec!["entry.jar", "index-v1.jar"],
        ),
    ];
    for (files, first, second) in cases {
        let repo = Repo::start(files).await;
        assert_eq!(latest_code(&repo.store(Some(&cache))).await, 22);
        assert_eq!(repo.requested(), first);

        assert_eq!(latest_code(&repo.store(Some(&cache))).await, 22);
        assert_eq!(repo.requested()[first.len()..], second);
        let last = repo.server.requests().pop().unwrap();
        assert!(last.header("if-none-match").is_some());
    }
}

#[tokio::test]
async fn changed_index_replaces_the_cached_one() {
    let cache = tempfile::tempdir().unwrap();
    let repo = Repo::start(Files::v2(1, &sample())).await;
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);

    let newer = package(&[version(30, "3.0", json!([]))]);
    repo.replace(Files::v2(2, &newer));
    for expected in [4, 5] {
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 30);
        assert_eq!(repo.requested().len(), expected);
    }
}

#[tokio::test]
async fn older_index_than_the_cached_one_is_ignored() {
    let cache = tempfile::tempdir().unwrap();
    let repo = Repo::start(Files::v2(5, &sample())).await;
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);

    let old = Files::v2(4, &package(&[version(10, "1.0", json!([]))]));
    repo.replace(old);
    for _ in 0..2 {
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
    }
    // Without the cache there is nothing to compare it with.
    assert_eq!(latest_code(&repo.store(None)).await, 10);
}

#[tokio::test]
async fn older_index_in_the_first_format_is_ignored() {
    let packages = json!({"org.example.app": [{
        "apkName": "a.apk", "hash": "00".repeat(32), "hashType": "sha256", "size": 1,
        "versionCode": 10,
    }]});
    for (timestamp, expected) in [(4, 22), (5, 10), (6, 10)] {
        let cache = tempfile::tempdir().unwrap();
        let repo = Repo::start(Files::v2(5, &sample())).await;
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);

        repo.replace(Files::v1(timestamp, &packages));
        for _ in 0..2 {
            let store = repo.store(Some(cache.path()));
            assert_eq!(latest_code(&store).await, expected, "{timestamp}");
        }
    }
}

#[tokio::test]
async fn older_index_of_a_mirror_is_ignored() {
    let cache = tempfile::tempdir().unwrap();
    let main = Repo::start(Files::v2(5, &sample())).await;
    let old = Files::v2(4, &package(&[version(10, "1.0", json!([]))]));
    let mirror = Repo::start(old).await;
    let servers = [&main.server, &mirror.server];
    assert_eq!(latest_code(&store(&servers, Some(cache.path()))).await, 22);

    main.replace(Files::default());
    assert_eq!(latest_code(&store(&servers, Some(cache.path()))).await, 22);
    assert_eq!(mirror.requested(), ["entry.jar"]);
}

#[tokio::test]
async fn repositories_with_the_same_key_have_separate_caches() {
    let cache = tempfile::tempdir().unwrap();
    let repo = Repo::start(Files::v2(5, &sample())).await;
    let archive = Files::v2(4, &package(&[version(10, "1.0", json!([]))]));
    let archive = Repo::start(archive).await;
    for (repo, expected) in [(&repo, 22), (&archive, 10), (&repo, 22), (&archive, 10)] {
        let store = repo.store(Some(cache.path()));
        assert_eq!(latest_code(&store).await, expected);
    }
    assert_eq!(archive.requested().len(), 3);
}

#[tokio::test]
async fn incomplete_update_does_not_replace_the_cache() {
    let cache = tempfile::tempdir().unwrap();
    let old = Files::v2(4, &sample());
    let newer = Files::v2(5, &package(&[version(30, "3.0", json!([]))]));
    let incomplete = newer.with("index-v2.json", b"{}".to_vec());
    let main = Repo::start(incomplete).await;
    let mirror = Repo::start(old).await;
    let servers = [&main.server, &mirror.server];
    for _ in 0..2 {
        assert_eq!(latest_code(&store(&servers, Some(cache.path()))).await, 22);
    }
}

#[tokio::test]
async fn age_of_the_index_is_known_without_an_etag() {
    let cache = tempfile::tempdir().unwrap();
    let new = Files::v2(5, &sample());
    let old = Files::v2(4, &package(&[version(10, "1.0", json!([]))]));
    let server = Server::start(move |number, request| {
        assert_eq!(request.header("if-none-match"), None);
        let files = if number < 2 { &new } else { &old };
        let name = requested(request);
        let (_, content) = files.0.iter().find(|(other, _)| *other == name).unwrap();
        Reply::new(200, content.clone())
    })
    .await;
    for _ in 0..2 {
        assert_eq!(
            latest_code(&store(&[&server], Some(cache.path()))).await,
            22
        );
    }
    assert_eq!(server.requests().len(), 3);
}

/// All files below a directory.
fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    entries
        .flat_map(|path| {
            if path.is_dir() {
                files_in(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[tokio::test]
async fn damaged_cache_is_replaced() {
    let damage: [fn(&mut Vec<u8>); 4] = [
        Vec::clear,
        |content| content.truncate(content.len() / 2),
        |content| {
            let middle = content.len() / 2;
            content[middle] ^= 1;
        },
        |content| content.iter_mut().for_each(|byte| *byte = b'x'),
    ];
    for damage in damage {
        let cache = tempfile::tempdir().unwrap();
        let repo = Repo::start(Files::v2(1, &sample())).await;
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
        let files = files_in(cache.path());
        assert_eq!(files.len(), 2);
        for path in files {
            let mut content = std::fs::read(&path).unwrap();
            damage(&mut content);
            std::fs::write(path, content).unwrap();
        }

        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
        let requests = repo.server.requests();
        assert_eq!(repo.requested()[2..], ["entry.jar", "index-v2.json"]);
        assert_eq!(requests[2].header("if-none-match"), None);
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
        assert_eq!(repo.requested()[4..], ["entry.jar"]);
    }
}

#[tokio::test]
async fn malformed_etag_in_the_cache_is_not_sent() {
    let cache = tempfile::tempdir().unwrap();
    let repo = Repo::start(Files::v2(1, &sample())).await;
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
    let mut files = files_in(cache.path()).into_iter();
    let path = files.find(|path| path.ends_with("entry.jar")).unwrap();
    let mut content = std::fs::read(&path).unwrap();
    content[1] = 0;
    std::fs::write(path, content).unwrap();

    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
    assert_eq!(repo.requested()[2..], ["entry.jar"]);
    assert_eq!(repo.server.requests()[2].header("if-none-match"), None);
}

#[tokio::test]
async fn unusable_cache_directory_does_no_harm() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let repo = Repo::start(Files::v2(1, &sample())).await;
    assert_eq!(latest_code(&repo.store(Some(file.path()))).await, 22);
}

#[tokio::test]
async fn mirror_replaces_an_address_that_fails() {
    let broken = Server::start(|_, _| Reply::new(403, "no")).await;
    let files = Files::v2(1, &sample());
    let lying = Repo::start(files.clone().with("index-v2.json", b"{}".to_vec())).await;
    let repo = Repo::start(files).await;

    let store = store(&[&broken, &lying.server, &repo.server], None);
    let release = latest(&store).await.unwrap();
    let url = release.variants[0].artifacts[0].url.expose();
    assert_eq!(*url, repo.server.url("/fdroid/repo/app_22.apk"));
}

#[tokio::test]
async fn error_is_about_the_main_address() {
    let main = Server::start(|_, _| Reply::new(403, "no")).await;
    let mirror = Server::start(|_, _| Reply::new(400, "no")).await;
    let error = latest(&store(&[&main, &mirror], None)).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::Http {
                status: Some(403),
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(mirror.requests().len(), 1);
}

#[tokio::test]
async fn name_of_a_file_stays_within_the_repository() {
    let cases = [
        ("/a b+%2e#?.apk", Some("/fdroid/repo/a%20b+%252e%23%3F.apk")),
        ("dir/a.apk", Some("/fdroid/repo/dir/a.apk")),
        ("//example.com/a.apk", None),
        ("/../a.apk", None),
        ("./a.apk", None),
        ("dir/", None),
        (".\t./.\n./a.apk", None),
        ("dir\r/a.apk", None),
        ("", None),
    ];
    for (name, expected) in cases {
        let mut version = version(1, "1", json!([]));
        version["file"]["name"] = json!(name);
        let repo = Repo::start(Files::v2(1, &package(&[version]))).await;
        let release = latest(&repo.store(None)).await;
        match expected {
            Some(path) => {
                let release = release.unwrap();
                let url = release.variants[0].artifacts[0].url.expose();
                assert_eq!(
                    url.as_str(),
                    format!("{}{}", repo.server.url(""), &path[1..])
                );
            }
            None => assert!(matches!(release, Err(Error::Parse(_))), "{name:?}"),
        }
    }
}

#[tokio::test]
async fn error_about_a_malformed_file_does_not_repeat_its_content() {
    let entry = signed("entry.json", &json!({"timestamp": "hunter2"}), &[&P256]);
    let mut version = version(1, "1", json!([]));
    version["file"]["size"] = json!("hunter2");
    for (files, name) in [
        (Files::default().with("entry.jar", entry), "entry.json"),
        (Files::v2(1, &package(&[version])), "index-v2.json"),
    ] {
        let repo = Repo::start(files).await;
        let error = latest(&repo.store(None)).await.unwrap_err().to_string();
        assert!(error.contains(name), "{error}");
        assert!(error.contains("expected u64"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }
}

#[tokio::test]
async fn package_that_is_not_an_apk_is_unsupported() {
    for (name, is_apk) in [("/ota_1.zip", false), ("/apk", false), ("/A.APK", true)] {
        let mut version = version(1, "1", json!([]));
        version["file"]["name"] = json!(name);
        let repo = Repo::start(Files::v2(1, &package(&[version]))).await;
        let release = latest(&repo.store(None)).await;
        if is_apk {
            release.unwrap();
        } else {
            assert!(
                matches!(&release, Err(Error::Unsupported(message)) if message.contains(name)),
                "{release:?}"
            );
        }
    }
}

#[tokio::test]
async fn debug_output_leaves_the_packages_out() {
    let repo = Repo::start(Files::v2(1, &sample())).await;
    let store = repo.store(None);
    latest(&store).await.unwrap();
    let output = format!("{store:?}");
    assert!(output.contains("Index(1 packages)"), "{output}");
    assert!(!output.contains("org.example.app"), "{output}");
}

#[tokio::test]
async fn slash_at_the_end_of_the_address_does_not_matter() {
    let repo = Repo::start(Files::v2(1, &sample())).await;
    let url = DownloadUrl::parse(repo.server.url("/fdroid/repo/").as_str()).unwrap();
    let repository = Repository::new("test", url, &fingerprint(&P256)).unwrap();
    let store = FDroid::new(repository, client(&config("")), None);
    assert_eq!(latest_code(&store).await, 22);
}

/// Packages of an index in the first format: one with one build.
fn package_v1(hash_type: &str, code: i64) -> Value {
    json!({"org.example.app": [{
        "apkName": "a.apk",
        "hash": "00".repeat(32),
        "hashType": hash_type,
        "size": 1,
        "versionCode": code,
    }]})
}

#[tokio::test]
async fn useless_index_in_the_first_format_is_not_cached() {
    let cache = tempfile::tempdir().unwrap();
    let main = Repo::start(Files::v1(5, &package_v1("sha512", 20))).await;
    let mirror = Repo::start(Files::v1(4, &package_v1("sha256", 10))).await;
    let servers = [&main.server, &mirror.server];
    for _ in 0..2 {
        assert_eq!(latest_code(&store(&servers, Some(cache.path()))).await, 10);
    }
}

#[tokio::test]
async fn address_that_is_behind_is_the_last_choice() {
    let cache = tempfile::tempdir().unwrap();
    let new = Files::v2(5, &sample());
    let old = Files::v2(4, &package(&[version(10, "1.0", json!([]))]));
    let main = Repo::start(new.clone()).await;
    let behind = Repo::start(old.clone()).await;
    let current = Repo::start(new).await;
    let all = [&main.server, &behind.server, &current.server];
    assert_eq!(latest_code(&store(&all, Some(cache.path()))).await, 22);

    for (files, servers, expected) in [
        (Files::default(), &all[..], &current),
        (Files::default(), &all[..2], &behind),
        (old.clone(), &all[..], &current),
        (old, &all[..2], &main),
    ] {
        main.replace(files);
        let release = latest(&store(servers, Some(cache.path()))).await.unwrap();
        let url = release.variants[0].artifacts[0].url.expose();
        assert_eq!(*url, expected.server.url("/fdroid/repo/app_22.apk"));
    }
}

#[tokio::test]
async fn address_that_is_behind_is_the_last_choice_in_every_format() {
    let v1 = |timestamp, code| Files::v1(timestamp, &package_v1("sha256", code));
    let v2 = |timestamp, code| Files::v2(timestamp, &package(&[version(code, "1.0", json!([]))]));
    for (new, old) in [
        (v1(5, 20), v1(4, 10)),
        (v1(5, 20), v2(4, 10)),
        (v2(5, 20), v1(4, 10)),
    ] {
        let cache = tempfile::tempdir().unwrap();
        let main = Repo::start(new.clone()).await;
        let current = Repo::start(new).await;
        let servers = [&main.server, &current.server];
        assert_eq!(latest_code(&store(&servers, Some(cache.path()))).await, 20);

        main.replace(old);
        let release = latest(&store(&servers, Some(cache.path()))).await.unwrap();
        assert_eq!(release.variants[0].version_code, Some(20));
        let url = release.variants[0].artifacts[0].url.expose();
        assert_eq!(url.port(), current.server.url("").port());
    }
}

#[tokio::test]
async fn older_index_in_the_second_format_is_ignored() {
    for (timestamp, expected) in [(4, 10), (5, 22), (6, 22)] {
        let cache = tempfile::tempdir().unwrap();
        let repo = Repo::start(Files::v1(5, &package_v1("sha256", 10))).await;
        assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 10);

        repo.replace(Files::v2(timestamp, &sample()));
        for _ in 0..2 {
            let store = repo.store(Some(cache.path()));
            assert_eq!(latest_code(&store).await, expected, "{timestamp}");
        }
        let mut files = files_in(cache.path()).into_iter();
        let is_kept = files.any(|path| path.ends_with("index-v1.jar"));
        assert_eq!(is_kept, expected == 10, "{timestamp}");
    }
}

#[tokio::test]
async fn first_format_stays_in_the_cache_until_the_second_one_is_there() {
    let cache = tempfile::tempdir().unwrap();
    let repo = Repo::start(Files::v1(5, &package_v1("sha256", 10))).await;
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 10);
    let old_format = files_in(cache.path()).pop().unwrap();
    std::fs::create_dir(old_format.with_file_name("entry.jar")).unwrap();

    repo.replace(Files::v2(6, &sample()));
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 22);
    repo.replace(Files::v2(4, &sample()));
    assert_eq!(latest_code(&repo.store(Some(cache.path()))).await, 10);
}
