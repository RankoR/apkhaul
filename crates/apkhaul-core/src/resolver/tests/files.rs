//! What is on the disk during a search and after it.

use std::cell::Cell;
use std::fs;
use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex};

use super::{Setup, by_source, http_error, release, request, tree, variant};
use crate::Error;
use crate::model::{ArtifactKind, DownloadArtifact};
use crate::resolver::files::path_key;
use crate::resolver::{
    Cause, Destination, DownloadReport, MAX_FILES, Outcome, PackageRequest, PassedOver,
    ResolverError,
};
use crate::tests::apk::Apk;
use crate::tests::server::Reply;

/// Puts every file at the top of the directory, whatever store it is from.
async fn download_to_top(
    setup: &Setup,
    request: &PackageRequest,
    name: impl Fn(&DownloadArtifact) -> String + Send + Sync,
) -> Result<DownloadReport, ResolverError> {
    let destination = |_: &_, _: &_, file: &DownloadArtifact| Ok(setup.path(&name(file)));
    let destination: &Destination<'_> = &destination;
    setup.resolver().download(request, destination, None).await
}

fn overwriting() -> PackageRequest {
    PackageRequest {
        overwrite: true,
        ..request()
    }
}

/// The error that ended the search, and the store with it.
fn stopped(result: Result<DownloadReport, ResolverError>) -> (String, Error) {
    match result {
        Err(ResolverError {
            cause:
                Cause::Stopped {
                    source: Some(source),
                    error,
                },
            ..
        }) => (source, error),
        other => panic!("{other:?}"),
    }
}

/// Makes the server break off after this many bytes and then fail for good.
fn interrupt(setup: &Setup, file: &DownloadArtifact, len: usize) {
    let path = format!("/{}", file.name.as_ref().unwrap());
    let content = vec![b'P'; file.size.unwrap().try_into().unwrap()];
    setup.reply(&path, move |request| match request.offset() {
        0 => Reply::new(200, content.clone()).cut_to(len),
        _ => Reply::new(404, ""),
    });
}

/// Puts an APK on the server. This happens each time before it is sent.
fn before_download(
    setup: &Setup,
    kind: ArtifactKind,
    name: &str,
    apk: &Apk,
    action: impl Fn() + Send + Sync + 'static,
) -> DownloadArtifact {
    let content = apk.build();
    let file = setup.file(kind, name, content.clone());
    setup.reply(&format!("/{name}"), move |_| {
        action();
        Reply::new(200, content.clone())
    });
    file
}

/// What was on the disk at some time.
type Seen = Arc<Mutex<Vec<String>>>;

/// Looks at the disk.
fn look(setup: &Setup) -> (Seen, impl Fn() + Send + Sync + use<>) {
    let seen = Seen::default();
    let (to, dir) = (Arc::clone(&seen), setup.dir.path().to_owned());
    (seen, move || *to.lock().unwrap() = tree(&dir))
}

#[tokio::test]
async fn directories_are_created() {
    let mut setup = Setup::new().await;
    setup.offer_app("store");
    let new = setup.path("a/b");
    let destination = |_: &_, _: &_, _: &_| Ok(new.join("../c/app.apk"));

    let report = setup.resolver();
    let report = report.download(&request(), &destination, None).await;

    let path = &report.unwrap().variants[0].files[0].path;
    assert_eq!(*path, new.join("../c/app.apk"));
    assert!(path.exists(), "it needs `a/b`");
    assert_eq!(setup.tree(), ["a/b/", "a/c/app.apk"]);
}

#[tokio::test]
async fn partial_file_is_found_again_through_an_empty_directory() {
    let mut setup = Setup::new().await;
    let file = setup.base("first.apk", &Apk::default());
    interrupt(&setup, &file, 100);
    setup.offer("first", vec![file]);
    setup.offer_app("second");
    let name = |file: &DownloadArtifact| match file.name.as_deref() {
        Some("first.apk") => "new/../first.apk".to_owned(),
        _ => "second.apk".to_owned(),
    };

    download_to_top(&setup, &request(), name).await.unwrap();

    assert_eq!(setup.tree(), ["second.apk"]);
}

#[tokio::test]
async fn only_new_directories_are_removed_after_a_failure() {
    let mut setup = Setup::new().await;
    fs::create_dir_all(setup.path("mine/empty")).unwrap();
    setup.offer_app("store");
    setup.reply("/store.apk", |_| Reply::new(404, ""));
    let dir = setup.path("mine/empty/new/newer");
    let destination = |_: &_, _: &_, _: &_| Ok(dir.join("app.apk"));

    let result = setup.resolver();
    let result = result.download(&request(), &destination, None).await;

    result.unwrap_err();
    assert_eq!(setup.tree(), ["mine/empty/"]);
}

#[tokio::test]
async fn directory_that_can_not_be_created_ends_the_search() {
    let mut setup = Setup::new().await;
    fs::write(setup.path("store"), "mine").unwrap();
    setup.offer_app("store");
    let dir = setup.path("store/new");
    let destination = |_: &_, _: &_, _: &_| Ok(dir.join("app.apk"));

    let result = setup.resolver();
    let result = result.download(&request(), &destination, None).await;

    let (_, error) = stopped(result);
    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    assert_eq!(fs::read(setup.path("store")).unwrap(), b"mine");
    assert!(setup.server.requests().is_empty());
}

#[tokio::test]
async fn existing_file_is_reported_before_anything_is_downloaded() {
    let mut setup = Setup::new().await;
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        setup.split("split.apk", &Apk::split("config.en")),
    ];
    setup.offer("store", files);
    setup.offer_app("next");
    fs::create_dir(setup.path("store")).unwrap();
    fs::write(setup.path("store/split.apk"), "mine").unwrap();

    let (source, error) = stopped(setup.download(&request()).await);

    assert_eq!(source, "store");
    let path = setup.path("store/split.apk");
    assert!(
        matches!(&error, Error::AlreadyExists(found) if *found == path),
        "{error:?}"
    );
    assert_eq!(fs::read(path).unwrap(), b"mine");
    assert_eq!(setup.tree(), ["store/split.apk"]);
    assert!(setup.server.requests().is_empty());

    setup.download(&overwriting()).await.unwrap();
    let split = fs::read(setup.path("store/split.apk")).unwrap();
    assert!(split.starts_with(b"PK"));
}

#[tokio::test]
async fn directory_at_a_destination_is_reported_before_anything_is_downloaded() {
    let mut setup = Setup::new().await;
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        setup.split("split.apk", &Apk::split("config.en")),
    ];
    setup.offer("store", files);
    fs::create_dir_all(setup.path("store/split.apk")).unwrap();
    fs::write(setup.path("store/base.apk"), "mine").unwrap();

    let (_, error) = stopped(setup.download(&overwriting()).await);

    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    assert_eq!(fs::read(setup.path("store/base.apk")).unwrap(), b"mine");
    assert_eq!(setup.tree(), ["store/base.apk", "store/split.apk/"]);
    assert!(setup.server.requests().is_empty());
}

#[tokio::test]
async fn partial_file_of_another_program_is_not_touched() {
    for name in ["split.apk.part", "split.apk.part.info"] {
        let mut setup = Setup::new().await;
        let files = vec![
            setup.base("base.apk", &Apk::default()),
            setup.split("split.apk", &Apk::split("config.en")),
        ];
        setup.offer("store", files);
        fs::create_dir(setup.path("store")).unwrap();
        fs::write(setup.path("store").join(name), "mine").unwrap();

        let (_, error) = stopped(setup.download(&overwriting()).await);

        assert!(matches!(error, Error::AlreadyExists(_)), "{error:?}");
        assert_eq!(setup.tree(), [format!("store/{name}")]);
        assert_eq!(fs::read(setup.path("store").join(name)).unwrap(), b"mine");
        assert!(setup.server.requests().is_empty());
    }
}

#[tokio::test]
async fn two_files_never_get_the_same_path() {
    for (first, second) in [
        ("app.apk", "app.apk"),
        ("app.apk", "APP.apk"),
        ("Ä.apk", "ä.apk"),
        ("app.apk", "./app.apk"),
        ("new/../app.apk", "app.apk"),
        ("a/app.apk", "a/b/../c/../app.apk"),
        ("new/../app.apk.part", "app.apk"),
        ("app.apk", "app.apk.part"),
        ("app.apk.part.info", "app.apk"),
    ] {
        let mut setup = Setup::new().await;
        let variants = vec![
            variant(vec![setup.base("first", &Apk::default())]),
            variant(vec![setup.base("second", &Apk::default())]),
        ];
        setup.offer_release(release("store", variants));
        setup.offer_app("next");
        let name = |file: &DownloadArtifact| match file.name.as_deref() {
            Some("first") => first.to_owned(),
            Some("second") => second.to_owned(),
            _ => "next.apk".to_owned(),
        };

        let report = download_to_top(&setup, &overwriting(), name).await.unwrap();

        assert_eq!(report.source, "next");
        let PassedOver { outcome, error, .. } = &report.passed_over[0];
        assert_eq!(*outcome, Outcome::Failed);
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert_eq!(setup.tree(), ["next.apk"]);
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[test]
fn parents_of_the_current_directory_are_not_ignored() {
    let keys = ["app.apk", "../app.apk", "../../app.apk", "../a/../app.apk"]
        .map(|path| path_key(Path::new(path)));

    assert_eq!(keys[1], keys[3]);
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[1], keys[2]);
}

#[cfg(unix)]
#[tokio::test]
async fn link_does_not_hide_that_two_files_have_the_same_path() {
    let mut setup = Setup::new().await;
    let files = vec![
        setup.base("app.apk", &Apk::default()),
        setup.split("link/app.apk", &Apk::split("config.en")),
    ];
    setup.offer("store", files);
    setup.offer_app("next");
    std::os::unix::fs::symlink(".", setup.path("link")).unwrap();

    let name = |file: &DownloadArtifact| file.name.clone().unwrap();
    let report = download_to_top(&setup, &request(), name).await.unwrap();

    assert_eq!(report.source, "next");
    let PassedOver { outcome, error, .. } = &report.passed_over[0];
    assert_eq!(*outcome, Outcome::Failed);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert_eq!(setup.server.requests().len(), 1);
    assert!(!setup.path("app.apk.part").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn next_store_can_use_the_path_of_a_failed_one_through_a_link() {
    let mut setup = Setup::new().await;
    let file = setup.base("link/app.apk", &Apk::default());
    interrupt(&setup, &file, 100);
    setup.offer("first", vec![file]);
    let file = setup.base("app.apk", &Apk::default());
    setup.offer("second", vec![file]);
    std::os::unix::fs::symlink(".", setup.path("link")).unwrap();

    let name = |file: &DownloadArtifact| file.name.clone().unwrap();
    let report = download_to_top(&setup, &request(), name).await.unwrap();

    assert_eq!(report.source, "second");
    assert!(setup.path("app.apk").exists());
    assert!(!setup.path("app.apk.part").exists());
}

#[tokio::test]
async fn files_of_failed_stores_count_for_the_limit() {
    let mut setup = Setup::new().await;
    for (id, count) in [("first", MAX_FILES), ("second", 3)] {
        let files = (0..count).map(|number| format!("{id}-{number}."));
        let files: Vec<_> = files
            .map(|name| setup.file(ArtifactKind::Obb, &name, "obb"))
            .collect();
        setup.reply(&format!("/{id}-{}.", count - 1), |_| Reply::new(404, ""));
        setup.offer(id, files);
    }

    let failure = setup.download(&request()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::Failed), "{failure:?}");
    let tree = setup.tree();
    let left = tree.iter().filter(|path| path.ends_with(".part"));
    let (first, second): (Vec<_>, Vec<_>) = left.partition(|path| path.starts_with("first"));
    // The third file of the second store was open too.
    assert_eq!((first.len(), second.len()), (MAX_FILES - 3, 2));
}

#[tokio::test]
async fn error_of_the_caller_counts_like_one_of_the_store() {
    let mut setup = Setup::new().await;
    setup.offer_app("first");
    setup.offer_app("second");
    let dir = setup.dir.path();
    let usual = by_source(dir);
    let destination = |release: &_, variant: &_, file: &DownloadArtifact| {
        if file.name.as_deref() == Some("first.apk") {
            return Err(Error::Parse("a bad name".into()));
        }
        usual(release, variant, file)
    };

    let report = setup.resolver();
    let report = report
        .download(&request(), &destination, None)
        .await
        .unwrap();

    assert_eq!(report.source, "second");
    assert_eq!(report.passed_over[0].outcome, Outcome::Failed);
}

#[tokio::test]
async fn nothing_is_at_its_destination_before_everything_is_checked() {
    let mut setup = Setup::new().await;
    let other = Apk {
        package: "org.example.other",
        ..Apk::split("config.en")
    };
    let (seen, look) = look(&setup);
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        before_download(&setup, ArtifactKind::SplitApk, "split.apk", &other, look),
    ];
    setup.offer("store", files);
    fs::create_dir(setup.path("store")).unwrap();
    fs::write(setup.path("store/base.apk"), "mine").unwrap();

    let failure = setup.download(&overwriting()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::Rejected), "{failure:?}");
    let seen = seen.lock().unwrap();
    assert!(seen.contains(&"store/base.apk.part".to_owned()), "{seen:?}");
    assert_eq!(setup.tree(), ["store/base.apk"]);
    assert_eq!(fs::read(setup.path("store/base.apk")).unwrap(), b"mine");
}

#[tokio::test]
async fn failed_download_is_continued_by_the_next_run() {
    let mut setup = Setup::new().await;
    let base = setup.base("base.apk", &Apk::default());
    let content = Apk::split("config.en").build();
    let split = setup.file(ArtifactKind::SplitApk, "split.apk", content.clone());
    setup.offer("store", vec![base, split]);
    setup.reply("/split.apk", {
        let content = content.clone();
        move |request| match request.offset() {
            0 => Reply::new(200, content.clone()).cut_to(100),
            _ => Reply::new(404, ""),
        }
    });

    let failure = setup.download(&request()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::Failed), "{failure:?}");
    let left = [
        "store/base.apk.part",
        "store/base.apk.part.info",
        "store/split.apk.part",
        "store/split.apk.part.info",
    ];
    assert_eq!(setup.tree(), left);

    let before = setup.server.requests().len();
    setup.reply("/split.apk", move |request| {
        Reply::rest_of(&content, request.offset())
    });
    setup.download(&request()).await.unwrap();
    assert_eq!(setup.tree(), ["store/base.apk", "store/split.apk"]);
    let requests = &setup.server.requests()[before..];
    let offsets: Vec<_> = requests.iter().map(|request| request.offset()).collect();
    assert_eq!(offsets, [100], "the base APK was complete");
}

#[tokio::test]
async fn partial_files_go_when_another_store_delivers() {
    let mut setup = Setup::new().await;
    let file = setup.base("first.apk", &Apk::default());
    interrupt(&setup, &file, 100);
    setup.offer("first", vec![file]);
    let (seen, look) = look(&setup);
    let apk = Apk::default();
    let second = before_download(&setup, ArtifactKind::Apk, "second.apk", &apk, look);
    setup.offer("second", vec![second]);

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.passed_over[0].outcome, Outcome::Failed);
    let seen = seen.lock().unwrap();
    let partial = "first/first.apk.part".to_owned();
    assert!(seen.contains(&partial), "{seen:?}");
    assert_eq!(setup.tree(), ["second/second.apk"]);
}

#[tokio::test]
async fn next_store_can_use_the_path_of_a_failed_one() {
    let mut setup = Setup::new().await;
    let file = setup.base("first.apk", &Apk::default());
    interrupt(&setup, &file, 100);
    setup.offer("first", vec![file]);
    let content = Apk::default().build();
    let second = setup.file(ArtifactKind::Apk, "second.apk", content.clone());
    setup.offer("second", vec![second]);

    let report = download_to_top(&setup, &request(), |_| "app.apk".into()).await;

    assert_eq!(report.unwrap().source, "second");
    assert_eq!(setup.tree(), ["app.apk"]);
    assert!(fs::read(setup.path("app.apk")).unwrap() == content);
}

#[tokio::test]
async fn refused_files_are_removed_although_a_failed_store_left_some() {
    let mut setup = Setup::new().await;
    let file = setup.base("first.apk", &Apk::default());
    interrupt(&setup, &file, 100);
    setup.offer("first", vec![file]);
    let other = Apk {
        package: "org.example.other",
        ..Apk::default()
    };
    let second = setup.base("second.apk", &other);
    setup.offer("second", vec![second]);
    setup.store("third", |_| Err(http_error()));

    let failure = setup.download(&request()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::Failed), "{failure:?}");
    assert_eq!(
        setup.tree(),
        ["first/first.apk.part", "first/first.apk.part.info"]
    );
}

/// Calls `look` whenever the search waits, because there it can be dropped.
async fn watched<T>(search: impl Future<Output = T>, look: impl Fn()) -> T {
    let mut search = pin!(search);
    poll_fn(|context| {
        let state = search.as_mut().poll(context);
        look();
        state
    })
    .await
}

#[tokio::test]
async fn interruption_can_not_leave_only_some_of_the_files() {
    let mut setup = Setup::new().await;
    let names = ["a.apk", "b.apk", "c.apk"];
    let files = vec![
        setup.base(names[0], &Apk::default()),
        setup.split(names[1], &Apk::split("config.en")),
        setup.split(names[2], &Apk::split("config.de")),
    ];
    setup.offer("store", files);
    let looks = Cell::new(0);
    let look = || {
        let is_there = |name: &&str| setup.path("store").join(name).exists();
        let count = names.iter().filter(|name| is_there(name)).count();
        assert!([0, names.len()].contains(&count), "{count}");
        looks.set(looks.get() + 1);
    };

    watched(setup.download(&request()), look).await.unwrap();

    assert!(looks.get() > names.len());
}

/// Two files, and what happens at the path of the second one while it is being downloaded.
async fn with_obstacle(obstacle: fn(PathBuf)) -> Setup {
    let mut setup = Setup::new().await;
    let path = setup.path("store/split.apk");
    let obstacle = move || obstacle(path.clone());
    let split = Apk::split("config.en");
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        before_download(
            &setup,
            ArtifactKind::SplitApk,
            "split.apk",
            &split,
            obstacle,
        ),
    ];
    setup.offer("store", files);
    setup.offer_app("next");
    setup
}

#[tokio::test]
async fn either_all_files_get_to_their_destinations_or_none() {
    let setup = with_obstacle(|path| fs::write(path, "mine").unwrap()).await;

    let look = || assert!(!setup.path("store/base.apk").exists());
    let (source, error) = stopped(watched(setup.download(&request()), look).await);

    assert_eq!(source, "store");
    assert!(matches!(error, Error::AlreadyExists(_)), "{error:?}");
    assert_eq!(fs::read(setup.path("store/split.apk")).unwrap(), b"mine");
    let left = [
        "store/split.apk",
        "store/split.apk.part",
        "store/split.apk.part.info",
    ];
    assert_eq!(setup.tree(), left);
}

#[tokio::test]
async fn file_that_can_not_be_moved_is_kept_for_the_next_run() {
    let setup = with_obstacle(|path| fs::create_dir(path).unwrap()).await;

    let (_, error) = stopped(setup.download(&overwriting()).await);

    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    let left = [
        "store/split.apk.part",
        "store/split.apk.part.info",
        "store/split.apk/",
    ];
    assert_eq!(setup.tree(), left);
}
