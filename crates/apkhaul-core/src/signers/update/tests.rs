use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::json;
use tempfile::TempDir;

use super::ListUpdater;
use crate::Error;
use crate::download::Progress;
use crate::http::RetryPolicy;
use crate::model::{Checksum, DownloadUrl};
use crate::signers::SignerList;
use crate::tests::server::{Reply, Request, Server, client_with, config, part};
use crate::tests::signer_list::{list, public_key, sign, unsigned};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

const NO_RETRIES: RetryPolicy = RetryPolicy {
    max_retries: 0,
    base_delay: Duration::ZERO,
    max_delay: Duration::ZERO,
};

/// A list from this time, with enough apps to break off in the middle.
fn list_from(built: u64) -> Vec<u8> {
    list(built, &records())
}

fn records() -> Vec<(&'static str, Checksum)> {
    ["a.b", "a.c", "a.d", "a.e"]
        .map(|app| (app, Checksum::Sha256([1; 32])))
        .to_vec()
}

fn is_for_header(request: &Request) -> bool {
    request.header("range") == Some("bytes=0-31")
}

/// Answers like the server of the releases.
fn publish(content: &[u8], request: &Request) -> Reply {
    publish_as("\"1\"", content, request)
}

/// It ignores `If-Range`, so only the `ETag` shows that this is another list than before.
fn publish_as(etag: &str, content: &[u8], request: &Request) -> Reply {
    match request.header("range") {
        Some(_) if is_for_header(request) => part(content, request),
        Some(_) => Reply::rest_of(content, request.offset()),
        None => Reply::new(200, content),
    }
    .with("etag", etag)
}

struct Setup {
    dir: TempDir,
    server: Server,
    updater: ListUpdater,
}

impl Setup {
    async fn new(reply: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(move |_, request| reply(request)).await;
        let updater = ListUpdater {
            client: client_with(&config(""), NO_RETRIES),
            url: DownloadUrl::parse(server.url("/signers.bin").as_str()).unwrap(),
            key: public_key(),
            dir: dir.path().join("data"),
            auto_update: true,
        };
        Self {
            dir,
            server,
            updater,
        }
    }

    async fn publishing(content: Vec<u8>) -> Self {
        Self::new(move |request| publish(&content, request)).await
    }

    fn data(&self) -> &Path {
        &self.updater.dir
    }

    fn has(self, content: &[u8]) -> Self {
        fs::create_dir(self.data()).unwrap();
        fs::write(SignerList::path_in(self.data()), content).unwrap();
        self
    }

    /// Pretends that the last check was at this time.
    fn checked(self, time: SystemTime) -> Self {
        let list = File::options()
            .write(true)
            .open(SignerList::path_in(self.data()));
        list.unwrap().set_modified(time).unwrap();
        self
    }

    /// The files in the directory and the content of the list.
    fn found(&self) -> (Vec<String>, Vec<u8>) {
        let entries = fs::read_dir(self.data()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let list = fs::read(SignerList::path_in(self.data())).unwrap_or_default();
        (names, list)
    }

    /// Fails to update a list, which stays as it is, and returns the error.
    async fn refuse(&self) -> Error {
        let before = self.found().1;
        let error = self.updater.update(None).await.unwrap_err();
        assert_eq!(
            self.found(),
            (vec!["signers.bin".into()], before),
            "{error}"
        );
        error
    }
}

#[tokio::test]
async fn first_list_is_downloaded() {
    let setup = Setup::publishing(list_from(5)).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let on_progress = {
        let seen = Arc::clone(&seen);
        Arc::new(move |progress: Progress| seen.lock().unwrap().push(progress)) as _
    };

    let update = setup.updater.update(Some(&on_progress)).await.unwrap();

    let path = setup.dir.path().join("data").join("signers.bin");
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({ "path": path.to_str().unwrap(), "built": 5, "apps": 4, "is_new": true })
    );
    assert_eq!(setup.found(), (vec!["signers.bin".into()], list_from(5)));
    let last = seen.lock().unwrap().last().copied().unwrap();
    assert_eq!(last.total, Some(last.downloaded));
}

#[tokio::test]
async fn only_a_newer_list_is_downloaded() {
    let setup = Setup::publishing(list_from(5)).await.has(&list_from(5));
    let update = setup.updater.update(None).await.unwrap();
    assert!(!update.is_new);
    assert_eq!(update.apps, 4);
    assert_eq!(setup.server.requests().len(), 1);

    let setup = Setup::publishing(list_from(6)).await.has(&list_from(5));
    let update = setup.updater.update(None).await.unwrap();
    assert!(update.is_new);
    assert_eq!(setup.found(), (vec!["signers.bin".into()], list_from(6)));

    let setup = Setup::publishing(list_from(4)).await.has(&list_from(5));
    let error = setup.refuse().await;
    assert!(error.to_string().contains("older"), "{error}");
    assert_eq!(setup.server.requests().len(), 1);
}

#[tokio::test]
async fn damaged_local_list_is_replaced() {
    let mut damaged = list_from(7);
    damaged[40] ^= 1;
    for current in [damaged, b"something else".to_vec()] {
        let setup = Setup::publishing(list_from(5)).await.has(&current);

        assert!(setup.updater.update(None).await.unwrap().is_new);

        assert_eq!(setup.found(), (vec!["signers.bin".into()], list_from(5)));
    }
}

#[tokio::test]
async fn list_that_is_not_from_the_publisher_is_refused() {
    let mut forged = list_from(6);
    *forged.last_mut().unwrap() ^= 1;
    let setup = Setup::publishing(forged).await.has(&list_from(5));

    let error = setup.refuse().await;

    assert!(matches!(error, Error::SignatureMismatch(_)), "{error:?}");
}

#[tokio::test]
async fn header_that_was_changed_in_transit_does_not_help_an_older_list() {
    let setup = Setup::new(|request| {
        let built = if is_for_header(request) { 6 } else { 4 };
        publish(&list_from(built), request)
    });
    let setup = setup.await.has(&list_from(5));

    let error = setup.refuse().await;

    assert!(error.to_string().contains("older"), "{error}");
    assert_eq!(setup.server.requests().len(), 2);
}

#[tokio::test]
async fn list_that_another_program_has_updated_meanwhile_stays() {
    for updated in [6, 7] {
        let path = Arc::new(OnceLock::<PathBuf>::new());
        let setup = Setup::new({
            let path = Arc::clone(&path);
            move |request| {
                fs::write(path.get().unwrap(), list_from(updated)).unwrap();
                publish(&list_from(6), request)
            }
        });
        let setup = setup.await.has(&list_from(5));
        path.set(SignerList::path_in(setup.data())).unwrap();

        let result = setup.updater.update(None).await;

        if updated == 6 {
            assert!(!result.unwrap().is_new);
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("older"), "{error}");
        }
        assert_eq!(
            setup.found(),
            (vec!["signers.bin".into()], list_from(updated))
        );
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[tokio::test]
async fn list_that_another_program_is_downloading_is_left_to_it() {
    let setup = Setup::publishing(list_from(6)).await.has(&list_from(5));
    let part = File::create(setup.data().join("signers.bin.part")).unwrap();
    part.lock().unwrap();

    let error = setup.updater.update(None).await.unwrap_err();

    assert!(
        matches!(&error, Error::Io { source, .. } if source.kind() == ErrorKind::WouldBlock),
        "{error:?}"
    );
    assert_eq!(setup.found().1, list_from(5));
}

#[tokio::test]
async fn list_that_changes_during_the_update_is_refused() {
    let setup = Setup::new(|request| {
        if is_for_header(request) {
            publish(&list_from(6), request)
        } else {
            publish(&list(7, &records()[1..]), request)
        }
    });
    let setup = setup.await.has(&list_from(5));

    let error = setup.refuse().await;

    assert!(matches!(error, Error::SizeMismatch { .. }), "{error:?}");
}

#[tokio::test]
async fn list_with_a_wrong_header_is_not_downloaded() {
    let with_count = |count: u32| {
        let mut content = unsigned(6, &records());
        content[12..16].copy_from_slice(&count.to_be_bytes());
        sign(content)
    };
    let mut unknown = unsigned(6, &records());
    unknown[11] = 2;
    for (content, message) in [
        (sign(unknown), "can't read"),
        (
            b"<!DOCTYPE html><title>Sign in to GitHub</title>".to_vec(),
            "isn't one",
        ),
        (with_count(3), "another length"),
        (with_count(u32::MAX), "another length"),
    ] {
        let setup = Setup::publishing(content).await.has(&list_from(5));

        let error = setup.refuse().await;

        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(error.to_string().contains(message), "{error}: {message}");
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[tokio::test]
async fn list_that_is_too_long_is_not_downloaded() {
    let count = 6_000_000_u32;
    let len = 32 + 48 * u64::from(count) + 64;
    let mut header = unsigned(6, &[]);
    header[12..16].copy_from_slice(&count.to_be_bytes());
    let reply = Reply::new(206, header).with("content-range", format!("bytes 0-31/{len}"));
    let setup = Setup::new(move |_| reply.clone()).await.has(&list_from(5));

    let error = setup.refuse().await;

    assert!(error.to_string().contains("too long"), "{error}");
    assert_eq!(setup.server.requests().len(), 1);
}

#[tokio::test]
async fn server_that_fails_leaves_the_old_list() {
    for (reply, status) in [
        (Reply::new(200, list_from(6)), None),
        (Reply::new(404, ""), Some(404)),
        (Reply::hang_up(), None),
    ] {
        let setup = Setup::new(move |_| reply.clone()).await.has(&list_from(5));

        let error = setup.refuse().await;

        assert!(
            matches!(error, Error::Http { status: found, .. } if found == status),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn interrupted_update_leaves_the_old_list_and_is_continued() {
    let setup = Setup::new(|request| {
        let reply = publish(&list_from(6), request);
        match request.header("range") {
            None => reply.cut_to(100),
            Some(_) => reply,
        }
    });
    let setup = setup.await.has(&list_from(5));

    let error = setup.updater.update(None).await.unwrap_err();
    assert!(matches!(error, Error::Http { .. }), "{error:?}");
    let (files, content) = setup.found();
    assert_eq!(
        files,
        ["signers.bin", "signers.bin.part", "signers.bin.part.info"]
    );
    assert_eq!(content, list_from(5));

    assert!(setup.updater.update(None).await.unwrap().is_new);
    assert_eq!(setup.found(), (vec!["signers.bin".into()], list_from(6)));
    let requests = setup.server.requests();
    assert_eq!(requests.last().unwrap().header("range"), Some("bytes=100-"));
}

/// The program updates the list with one retry while it does something else.
#[tokio::test]
async fn one_retry_is_enough_if_an_interrupted_update_can_not_be_continued() {
    let newest = Arc::new(AtomicU64::new(6));
    let mut setup = Setup::new({
        let newest = Arc::clone(&newest);
        move |request| {
            let newest = newest.load(Ordering::Relaxed);
            let reply = publish_as(&format!("\"{newest}\""), &list_from(newest), request);
            match request.header("range") {
                None if newest == 6 => reply.cut_to(100),
                _ => reply,
            }
        }
    })
    .await
    .has(&list_from(5));
    setup.updater.update(None).await.unwrap_err();
    assert_eq!(setup.found().0.len(), 3);
    newest.store(7, Ordering::Relaxed);
    setup.updater.client = client_with(
        &config(""),
        RetryPolicy {
            max_retries: 1,
            ..NO_RETRIES
        },
    );

    assert!(setup.updater.update(None).await.unwrap().is_new);

    assert_eq!(setup.found(), (vec!["signers.bin".into()], list_from(7)));
    let requests = setup.server.requests();
    let ranges: Vec<_> = requests.iter().map(|it| it.header("range")).collect();
    let header = Some("bytes=0-31");
    assert_eq!(ranges, [header, None, header, Some("bytes=100-"), None]);
}

#[tokio::test]
async fn unusable_directory_is_an_error() {
    let setup = Setup::publishing(list_from(5)).await;
    fs::write(setup.data(), "a file").unwrap();
    let error = setup.updater.update(None).await.unwrap_err();
    assert!(matches!(error, Error::Io { .. }), "{error:?}");

    let setup = Setup::publishing(list_from(5)).await;
    fs::create_dir_all(SignerList::path_in(setup.data())).unwrap();
    let error = setup.updater.update(None).await.unwrap_err();
    assert!(matches!(error, Error::Io { .. }), "{error:?}");
}

#[tokio::test]
async fn configured_proxy_is_used() {
    let proxy = Server::start(|_, request| publish(&list_from(5), request)).await;
    let config = config(&format!("network.proxy = \"{}\"", proxy.url("")));
    let dir = tempfile::tempdir().unwrap();
    let updater = ListUpdater {
        url: DownloadUrl::parse("http://list.example/signers.bin").unwrap(),
        key: public_key(),
        ..ListUpdater::new(&config, dir.path(), NO_RETRIES).unwrap()
    };

    assert!(updater.update(None).await.unwrap().is_new);

    let requests = proxy.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.line, "GET http://list.example/signers.bin");
    }
}

#[tokio::test]
async fn update_is_due_a_week_after_the_last_check() {
    let now = SystemTime::now();
    for (checked, is_due) in [
        (now, false),
        (now - 6 * DAY, false),
        (now - 8 * DAY, true),
        (now + DAY, true),
    ] {
        let setup = Setup::publishing(list_from(5)).await.has(&list_from(5));
        let setup = setup.checked(checked);

        assert_eq!(setup.updater.is_due().await, is_due, "{checked:?}");

        assert!(setup.server.requests().is_empty());
    }
}

#[tokio::test]
async fn update_is_not_due_after_one() {
    for published in [5, 6] {
        let setup = Setup::publishing(list_from(published)).await;
        let setup = setup
            .has(&list_from(5))
            .checked(SystemTime::now() - 8 * DAY);

        let update = setup.updater.update(None).await.unwrap();

        assert_eq!(update.is_new, published == 6);
        assert!(!setup.updater.is_due().await);
    }
}

#[tokio::test]
async fn failed_update_stays_due_until_it_is_postponed() {
    let setup = Setup::new(|_| Reply::new(503, "")).await;
    let setup = setup
        .has(&list_from(5))
        .checked(SystemTime::now() - 8 * DAY);

    setup.refuse().await;
    assert!(setup.updater.is_due().await);

    setup.updater.postpone().await;
    assert!(!setup.updater.is_due().await);
    let list = SignerList::path_in(setup.data());
    let checked = fs::metadata(&list).unwrap().modified().unwrap();
    let setup = setup.checked(checked - DAY);
    assert!(setup.updater.is_due().await);
}

#[tokio::test]
async fn postponing_an_update_creates_no_list() {
    let setup = Setup::publishing(list_from(5)).await;

    setup.updater.postpone().await;

    assert!(!setup.data().exists());
}

#[tokio::test]
async fn update_is_never_due_without_a_list_or_if_it_is_turned_off() {
    let setup = Setup::publishing(list_from(5)).await;
    assert!(!setup.updater.is_due().await);

    let setup = setup
        .has(&list_from(5))
        .checked(SystemTime::now() - 8 * DAY);
    let with = |text: &str| ListUpdater::new(&config(text), setup.data(), NO_RETRIES).unwrap();
    assert!(with("").is_due().await);
    assert!(!with("signers.auto_update = false").is_due().await);
}
