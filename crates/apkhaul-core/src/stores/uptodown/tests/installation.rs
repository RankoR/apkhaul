//! What an installation of apkhaul keeps, and what it tells the user.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::devices::{REGISTRATION, query, registered, shop};
use super::{
    ARM32, ARM64, Shop, abis, adapter, adapter_in, all, at_first, count, failure, package, sdk,
    variants,
};
use crate::model::ResolveQuery;
use crate::store::Store;
use crate::stores::uptodown::Uptodown;
use crate::stores::uptodown::installation::{LOCK, SECRET, parse, stored};
use crate::tests::log::Log;
use crate::tests::server::{Reply, Server};

const WARNING: &str = "WARN message=the terms of Uptodown forbid";
const NOT_KEPT: &str = "WARN message=can't keep the made-up devices";

/// A valid secret, and the identifier that the device for `query` has with it.
const KNOWN: (&str, &str) = (
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "035dee89d279b8e5",
);

/// The directory of the adapter in this cache.
fn own(cache: &TempDir) -> PathBuf {
    cache.path().join("uptodown")
}

fn with_file(name: &str, content: &[u8]) -> TempDir {
    let cache = tempfile::tempdir().unwrap();
    fs::create_dir(own(&cache)).unwrap();
    fs::write(own(&cache).join(name), content).unwrap();
    cache
}

/// The identifier that a new value with this cache registers.
async fn identifier(cache: Option<&Path>) -> String {
    let (server, _) = shop().open().await;
    let adapter = adapter_in(&server, cache);
    adapter.resolve(&package(), &query()).await.unwrap();
    let devices = registered(&server);
    assert_eq!(devices.len(), 1);
    devices[0]["identifier"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn device_is_registered_once_by_all_processes_of_an_installation() {
    let cache = tempfile::tempdir().unwrap();
    let (server, _) = shop().open().await;
    for _ in 0..3 {
        let adapter = adapter_in(&server, Some(cache.path()));
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
        assert_eq!(count(&server, REGISTRATION), 1);
    }
}

#[tokio::test]
async fn other_installation_has_other_devices() {
    let caches = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let mut identifiers = HashSet::new();
    for cache in &caches {
        let id = identifier(Some(cache.path())).await;
        assert_eq!(identifier(Some(cache.path())).await, id);
        let is_hex = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        assert!(id.len() == 16 && id.bytes().all(is_hex), "{id}");
        identifiers.insert(id);
    }
    // Without a cache, each value is like an installation of its own.
    identifiers.insert(identifier(None).await);
    identifiers.insert(identifier(None).await);
    // The same goes for a cache that was deleted.
    fs::remove_dir_all(own(&caches[0])).unwrap();
    identifiers.insert(identifier(Some(caches[0].path())).await);
    assert_eq!(identifiers.len(), 5);
}

#[test]
fn every_part_of_the_secret_is_random() {
    let [first, second] = [(); 2].map(|()| stored(tempfile::tempdir().unwrap().path()).unwrap());
    let parts = |secret: String| -> Vec<_> {
        let parts = secret.as_bytes().chunks(8);
        parts.map(<[u8]>::to_vec).collect()
    };
    let (first, second) = (parts(first), parts(second));
    assert_eq!((first.len(), second.len()), (8, 8));
    let all: HashSet<_> = first.into_iter().chain(second).collect();
    assert_eq!(all.len(), 16);
}

#[tokio::test]
async fn damaged_secret_is_replaced() {
    let digits = KNOWN.0;
    let damaged = [
        Vec::new(),
        digits.as_bytes()[1..].to_vec(),
        format!("{digits}\n").into(),
        // What a crash of the system can leave
        vec![0; 64],
        "ä".repeat(32).into(),
        vec![0xff; 64],
        vec![b'a'; 1 << 20],
    ];
    for content in damaged {
        let cache = with_file(SECRET, &content);
        let (log, _guards) = Log::start();
        let id = identifier(Some(cache.path())).await;
        assert_eq!(identifier(Some(cache.path())).await, id);
        assert!(!log.text().contains(NOT_KEPT), "{}", log.text());

        let secret = fs::read(own(&cache).join(SECRET)).unwrap();
        assert_ne!(secret, content);
        assert_eq!(secret.len(), 64);
        let names = fs::read_dir(own(&cache)).unwrap();
        let names: HashSet<_> = names.map(|it| it.unwrap().file_name()).collect();
        assert_eq!(names, [SECRET, LOCK].map(Into::into).into());
    }
}

#[tokio::test]
async fn existing_secret_is_used() {
    let cache = with_file(SECRET, KNOWN.0.as_bytes());
    assert_eq!(identifier(Some(cache.path())).await, KNOWN.1);
    let secret = fs::read_to_string(own(&cache).join(SECRET)).unwrap();
    assert_eq!(secret, KNOWN.0);
}

#[test]
fn huge_file_isnt_read_to_the_end() {
    let mut file = io::repeat(b'a').take(1 << 20);
    assert_eq!(parse(&mut file).unwrap(), None);
    assert_eq!(file.limit(), (1 << 20) - 65);
}

/// Checks that queries work without a stored secret, although there is a directory for it.
async fn works_without_a_stored_secret(cache: &Path) {
    let (log, _guards) = Log::start();
    // The store forgets the device once.
    let forgets = Arc::new(Mutex::new(false));
    let shop = shop().intercept({
        let forgets = Arc::clone(&forgets);
        move |target, _| {
            let is_forgotten =
                target.contains("/versions?") && std::mem::take(&mut *forgets.lock().unwrap());
            is_forgotten.then(|| failure(404, -75))
        }
    });
    let (server, _) = shop.open().await;
    let adapter = adapter_in(&server, Some(cache));
    for _ in 0..2 {
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
        *forgets.lock().unwrap() = true;
    }
    let devices = registered(&server);
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0], devices[1]);
    assert_eq!(log.text().matches(NOT_KEPT).count(), 1, "{}", log.text());
    let id = devices[0]["identifier"].as_str().unwrap();
    assert!(!log.text().contains(id), "{}", log.text());

    assert_ne!(identifier(Some(cache)).await, id);
}

#[tokio::test]
async fn cache_that_cant_be_used_isnt_an_error() {
    // The cache is a file.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cache");
    fs::write(&file, "mine").unwrap();
    works_without_a_stored_secret(&file).await;
    assert_eq!(fs::read(&file).unwrap(), b"mine");

    // A directory is where one of the files should be.
    for name in [SECRET, LOCK] {
        let cache = tempfile::tempdir().unwrap();
        fs::create_dir_all(own(&cache).join(name)).unwrap();
        works_without_a_stored_secret(cache.path()).await;
        assert!(own(&cache).join(name).is_dir());
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn allow(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Whether the user may do everything, whatever the permissions are.
    fn is_root(cache: &TempDir) -> bool {
        let file = cache.path().join("probe");
        fs::write(&file, "").unwrap();
        allow(&file, 0);
        File::open(&file).is_ok()
    }

    #[tokio::test]
    async fn read_only_cache_isnt_an_error() {
        let cache = tempfile::tempdir().unwrap();
        fs::create_dir(own(&cache)).unwrap();
        if is_root(&cache) {
            return;
        }
        allow(&own(&cache), 0o500);
        works_without_a_stored_secret(cache.path()).await;

        let cache = with_file(SECRET, b"damaged");
        allow(&own(&cache), 0o500);
        works_without_a_stored_secret(cache.path()).await;
        // Or the test couldn't delete it.
        allow(&own(&cache), 0o700);
        assert_eq!(fs::read(own(&cache).join(SECRET)).unwrap(), b"damaged");
    }

    #[tokio::test]
    async fn read_only_cache_with_a_secret_is_used() {
        // There is no file for the lock, and none can be made.
        let cache = with_file(SECRET, KNOWN.0.as_bytes());
        allow(&own(&cache), 0o500);
        let id = identifier(Some(cache.path())).await;
        allow(&own(&cache), 0o700);
        assert_eq!(id, KNOWN.1);
    }

    #[tokio::test]
    async fn unreadable_secret_isnt_an_error() {
        let cache = with_file(SECRET, "a".repeat(64).as_bytes());
        if is_root(&cache) {
            return;
        }
        let file = own(&cache).join(SECRET);
        allow(&file, 0);
        works_without_a_stored_secret(cache.path()).await;
        allow(&file, 0o600);
        assert_eq!(fs::read(&file).unwrap(), "a".repeat(64).as_bytes());
    }

    #[test]
    fn nobody_else_can_read_the_secret() {
        let new = tempfile::tempdir().unwrap();
        let damaged = with_file(SECRET, b"damaged");
        allow(&own(&damaged).join(SECRET), 0o644);
        for cache in [new, damaged] {
            stored(&own(&cache)).unwrap();
            let metadata = fs::metadata(own(&cache).join(SECRET)).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn links_are_replaced_and_not_followed() {
        let cache = tempfile::tempdir().unwrap();
        fs::create_dir(own(&cache)).unwrap();
        let victim = cache.path().join("victim");
        fs::write(&victim, "mine").unwrap();
        for name in [SECRET, LOCK] {
            symlink(&victim, own(&cache).join(name)).unwrap();
        }
        let secret = stored(&own(&cache)).unwrap();
        assert_eq!(stored(&own(&cache)).unwrap(), secret);
        assert_eq!(fs::read(&victim).unwrap(), b"mine");
    }
}

#[test]
fn processes_that_start_together_have_the_same_secret() {
    const PROCESSES: usize = 8;
    for content in [None, Some("damaged")] {
        for _ in 0..50 {
            let cache = tempfile::tempdir().unwrap();
            if let Some(content) = content {
                fs::create_dir(own(&cache)).unwrap();
                fs::write(own(&cache).join(SECRET), content).unwrap();
            }
            let start = Barrier::new(PROCESSES);
            let secrets: HashSet<_> = std::thread::scope(|scope| {
                let run = || {
                    start.wait();
                    stored(&own(&cache)).unwrap()
                };
                let threads = [(); PROCESSES].map(|()| scope.spawn(run));
                threads.map(|it| it.join().unwrap()).into()
            });
            assert_eq!(secrets.len(), 1);
            let secret = fs::read_to_string(own(&cache).join(SECRET)).unwrap();
            assert!(secrets.contains(&secret));
        }
    }
}

#[tokio::test]
async fn two_values_that_start_together_have_the_same_devices() {
    let cache = tempfile::tempdir().unwrap();
    // Otherwise, the mock would accept only the token of one of them.
    let same_token = Reply::new(200, r#"{"token":"token-1"}"#);
    let shop = Shop {
        token: 1.into(),
        ..shop().answering("/auth/token", same_token)
    };
    let (server, _) = shop.open().await;
    let adapters = [(); 2].map(|()| adapter_in(&server, Some(cache.path())));
    let (package, query) = (package(), sdk(33, all(abis(&[ARM64, ARM32]))));
    let results = tokio::join!(
        adapters[0].resolve(&package, &query),
        adapters[1].resolve(&package, &query),
    );
    assert!(results.0.is_ok() && results.1.is_ok(), "{results:?}");
    let devices = registered(&server);
    let ids: HashSet<_> = devices.iter().map(|it| &it["identifier"]).collect();
    let kinds: HashSet<_> = devices.iter().map(|it| &it["supportedABIs"]).collect();
    assert_eq!((ids.len(), kinds.len()), (2, 2), "{devices:?}");
}

#[tokio::test]
async fn waiting_for_another_process_doesnt_hold_up_other_tasks() {
    let cache = with_file(LOCK, b"");
    let lock = File::options().write(true).open(own(&cache).join(LOCK));
    let lock = lock.unwrap();
    lock.lock().unwrap();
    // Without this, the test would hang instead of failing.
    let backup = lock.try_clone().unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        let _ = backup.unlock();
    });
    let (server, _) = shop().open().await;
    let adapter = adapter_in(&server, Some(cache.path()));
    let package = package();
    let query = query();
    let start = Instant::now();
    tokio::select! {
        _ = adapter.resolve(&package, &query) => panic!("it doesn't wait"),
        () = tokio::time::sleep(Duration::from_millis(200)) => {}
    }
    assert!(start.elapsed() < Duration::from_secs(9));
    assert_eq!(count(&server, "/versions?"), 0);
    lock.unlock().unwrap();
    let result = adapter.resolve(&package, &query).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}

#[test]
fn lock_that_nobody_releases_is_no_obstacle() {
    let known = with_file(SECRET, KNOWN.0.as_bytes());
    let new = with_file(LOCK, b"");
    fs::write(own(&known).join(LOCK), "").unwrap();
    // Reading the file is enough to lock it.
    let locks = [&known, &new].map(|cache| File::open(own(cache).join(LOCK)).unwrap());
    let [first, second] = &locks;
    first.lock().unwrap();
    second.lock().unwrap();
    let backups = [first, second].map(|lock| lock.try_clone().unwrap());
    // Without this, the test would hang instead of failing.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        for lock in backups {
            let _ = lock.unlock();
        }
    });
    let start = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(stored(&own(&known)).unwrap(), KNOWN.0));
        scope.spawn(|| {
            let error = stored(&own(&new)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        });
    });
    assert!(start.elapsed() < Duration::from_secs(19));
    assert!(!own(&new).join(SECRET).exists());
}

/// Opens a store that notes for each request how many warnings there were before it.
async fn watched(log: &Log, shop: Shop) -> (Server, Uptodown, Arc<Mutex<Vec<usize>>>) {
    let warnings: Arc<Mutex<Vec<usize>>> = Arc::default();
    let shop = shop.intercept({
        let (log, warnings) = (log.clone(), Arc::clone(&warnings));
        move |_, _| {
            let count = log.text().matches(WARNING).count();
            warnings.lock().unwrap().push(count);
            None
        }
    });
    let (server, adapter) = shop.open().await;
    (server, adapter, warnings)
}

#[tokio::test]
async fn user_is_warned_once_before_the_first_request() {
    let (log, _guards) = Log::start();
    let (server, first, warnings) = watched(&log, shop()).await;
    let package = package();
    let query = query();
    let unsupported = ResolveQuery {
        region: Some("US".into()),
        ..query.clone()
    };
    assert!(first.resolve(&package, &unsupported).await.is_err());
    assert!(!log.text().contains(WARNING), "{}", log.text());

    let results = tokio::join!(
        first.resolve(&package, &query),
        first.resolve(&package, &query),
        first.list_versions(&package, &query),
    );
    assert!(results.0.is_ok() && results.1.is_ok() && results.2.is_ok());
    first.resolve(&package, &query).await.unwrap();
    let requests = std::mem::take(&mut *warnings.lock().unwrap());
    assert_eq!(requests, vec![1; server.requests().len()]);

    let second = adapter(&server);
    second.resolve(&package, &query).await.unwrap();
    assert!(warnings.lock().unwrap().iter().all(|count| *count == 2));
    assert!(log.text().contains("made-up devices"), "{}", log.text());
}

#[tokio::test]
async fn no_output_has_a_secret() {
    let (log, _guards) = Log::start();
    let cache = tempfile::tempdir().unwrap();
    let mut output = String::new();
    let mut devices = Vec::new();
    for shop in [
        shop(),
        shop().intercept(at_first(REGISTRATION, 1, Reply::new(503, ""))),
        shop().answering(REGISTRATION, failure(400, -28)),
        shop().answering(REGISTRATION, Reply::new(200, "<html>")),
        shop().answering("/versions?", failure(404, -75)),
        shop().answering("/versions?", failure(400, -51)),
        shop().answering("/versions?", Reply::new(500, "")),
        shop().answering("/versions?", Reply::new(302, "").with("location", "/")),
        shop().answering("/versions?", Reply::new(200, "<html>")),
        shop().answering("/versions?", Reply::hang_up()),
    ] {
        let (server, _) = shop.open().await;
        let adapter = adapter_in(&server, Some(cache.path()));
        let result = adapter.resolve(&package(), &query()).await;
        if let Err(error) = &result {
            output += &format!("{error} {} ", serde_json::to_string(error).unwrap());
        }
        output += &format!("{result:?} {adapter:?} ");
        devices.extend(registered(&server));
    }
    output += &log.text();
    assert!(output.contains("registers a device"), "{output}");
    assert!(output.contains("Installation"), "{output}");

    let secret = fs::read_to_string(own(&cache).join(SECRET)).unwrap();
    assert!(!output.contains(&secret), "{output}");
    for device in devices {
        let id = device["identifier"].as_str().unwrap();
        assert!(!output.contains(id), "{output}");
    }
}
