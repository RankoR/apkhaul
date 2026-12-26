use std::fs::{self, File};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apkhaul_core::Error;
use apkhaul_core::config::{Config, ConfigLayer};
use apkhaul_core::signers::{ListUpdate, SignerList};
use tempfile::TempDir;

use super::WeeklyUpdate;
use crate::output::Text;

const LONG: Duration = Duration::from_secs(30);

/// Nobody can listen on port 0.
const NOBODY: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

/// A configuration with this proxy, so that no request leaves the computer.
fn config(proxy: SocketAddr, options: &str) -> Config {
    let proxy = format!("network.proxy = 'http://{proxy}'\n");
    ConfigLayer::from_toml(&(proxy + options)).unwrap().into()
}

/// A directory with a list that was last checked so many days ago. A damaged one is good enough, because it
/// would be replaced as well.
fn with_list(days: u64) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = SignerList::path_in(dir.path());
    fs::write(&path, "a list").unwrap();
    let checked = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(checked).unwrap();
    dir
}

async fn start(dir: &TempDir, config: &Config) -> Option<WeeklyUpdate> {
    let data_dir = Some(dir.path().to_owned());
    WeeklyUpdate::start(config, data_dir).await.unwrap()
}

/// Checks that the update has left the list alone and will run again, but not today.
async fn assert_postponed(dir: &TempDir) {
    let list = fs::read(SignerList::path_in(dir.path())).unwrap();
    assert_eq!(list, b"a list");
    assert!(start(dir, &config(NOBODY, "")).await.is_none());
}

#[tokio::test]
async fn weekly_update_runs_only_for_a_list_that_is_a_week_old() {
    let config = |options| config(NOBODY, options);
    let off = "signers.auto_update = false";

    assert!(start(&with_list(8), &config("")).await.is_some());
    assert!(start(&with_list(6), &config("")).await.is_none());
    assert!(start(&with_list(8), &config(off)).await.is_none());
    let without_list = tempfile::tempdir().unwrap();
    assert!(start(&without_list, &config("")).await.is_none());
    let nowhere = WeeklyUpdate::start(&config(""), None).await.unwrap();
    assert!(nowhere.is_none());
}

#[tokio::test]
async fn failed_weekly_update_says_why_and_how_to_turn_it_off() {
    let dir = with_list(8);
    let update = start(&dir, &config(NOBODY, "")).await.unwrap();

    let problem = update.problem(LONG).await.unwrap();

    let start = "can't update the local list of signers, so the old one stays: ";
    let reason = problem.strip_prefix(start).unwrap();
    assert!(reason.contains("github.com"), "{problem}");
    assert!(reason.contains("signers.auto_update = false"), "{problem}");
    assert_postponed(&dir).await;
}

#[tokio::test]
async fn weekly_update_is_tried_twice() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = config(proxy.local_addr().unwrap(), "");
    let tries = Arc::new(AtomicU32::new(0));
    // It accepts connections and closes them until the tests end.
    thread::spawn({
        let tries = Arc::clone(&tries);
        move || {
            for _connection in proxy.incoming() {
                tries.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let dir = with_list(8);
    let update = start(&dir, &config).await.unwrap();

    assert!(update.problem(LONG).await.is_some());

    assert_eq!(tries.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn weekly_update_that_takes_too_long_is_ended() {
    // It accepts connections, but never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = with_list(8);
    let config = config(silent.local_addr().unwrap(), "");
    let update = start(&dir, &config).await.unwrap();

    let problem = update.problem(Duration::from_millis(50)).await.unwrap();

    assert!(problem.contains("takes too long"), "{problem}");
    assert!(problem.contains("`apkhaul signers update`"), "{problem}");
    assert_postponed(&dir).await;
}

#[tokio::test]
async fn weekly_update_is_not_mentioned_if_it_works_or_another_run_does_it() {
    let updated = ListUpdate {
        path: "data/signers.bin".into(),
        built: UNIX_EPOCH,
        apps: 3,
        is_new: true,
    };
    let locked = Error::Io {
        context: "can't open the file".into(),
        source: ErrorKind::WouldBlock.into(),
    };
    for result in [Ok(updated), Err(locked)] {
        let dir = with_list(8);
        let update = start(&dir, &config(NOBODY, "")).await.unwrap();
        let update = WeeklyUpdate {
            task: tokio::spawn(async { result }),
            ..update
        };

        assert_eq!(update.problem(LONG).await, None);

        // The other run says when the next one is due.
        assert!(start(&dir, &config(NOBODY, "")).await.is_some());
    }
}

#[test]
fn people_see_how_old_the_list_is_and_where() {
    let update = ListUpdate {
        path: "data/signers.bin".into(),
        built: UNIX_EPOCH + Duration::from_secs(1_798_303_186),
        apps: 3,
        is_new: true,
    };
    let details = "3 apps, built on Sat, 26 Dec 2026 16:39:46 GMT";

    assert_eq!(
        update.lines(),
        [
            format!("downloaded a new list of signers: {details}"),
            "  data/signers.bin".to_owned()
        ]
    );
    let update = ListUpdate {
        is_new: false,
        ..update
    };
    assert_eq!(
        update.lines()[0],
        format!("the list of signers is the newest one: {details}")
    );
}
