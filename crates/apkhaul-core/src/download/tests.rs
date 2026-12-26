use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flate2::Compression;
use tempfile::TempDir;
use url::Url;

use super::{
    DownloadRequest, DownloadedFile, MAX_SIZE, Pending, Progress, ProgressCallback, download,
};
use crate::model::{ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl};
use crate::tests::apk::Apk;
use crate::tests::server::{Reply, Request, Server, client, config};
use crate::{Error, Result};

const CONTENT: &[u8] = b"0123456789";
const ETAG: &str = "\"v1\"";

fn sha256() -> Checksum {
    let hex = "84d89877f0d4041efb6bf91a16f0248f2fd573e6af05c19f96bedb9f882f7882";
    Checksum::from_hex(ChecksumAlgorithm::Sha256, hex).unwrap()
}

fn sha1() -> Checksum {
    let hex = "87acec17cd9dcd20a716cc2cf67417b71c8a7016";
    Checksum::from_hex(ChecksumAlgorithm::Sha1, hex).unwrap()
}

fn md5() -> Checksum {
    let hex = "781e5e245d69b566979b86e28d23f2c7";
    Checksum::from_hex(ChecksumAlgorithm::Md5, hex).unwrap()
}

struct Setup {
    dir: TempDir,
    server: Server,
}

impl Setup {
    async fn new(handler: impl Fn(usize, &Request) -> Reply + Send + Sync + 'static) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            server: Server::start(handler).await,
        }
    }

    /// Replies with these in turn and repeats the last one.
    async fn with_replies(replies: Vec<Reply>) -> Self {
        let last = replies.len() - 1;
        Self::new(move |number, _| replies[number.min(last)].clone()).await
    }

    fn dest(&self) -> PathBuf {
        self.dir.path().join("app.apk")
    }

    fn part(&self) -> PathBuf {
        self.dir.path().join("app.apk.part")
    }

    fn request(&self) -> DownloadRequest {
        self.request_for(&self.server.url("/app.apk?token=secret"))
    }

    fn request_for(&self, url: &Url) -> DownloadRequest {
        DownloadRequest {
            url: DownloadUrl::parse(url.as_str()).unwrap(),
            dest: self.dest(),
            size: None,
            checksums: Vec::new(),
            overwrite: false,
        }
    }

    async fn download(&self, request: &DownloadRequest) -> Result<DownloadedFile> {
        download(&client(&config("")), request, None).await
    }

    /// Names of the files in the directory of the destination.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<_> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }

    fn offsets(&self) -> Vec<usize> {
        self.server.requests().iter().map(Request::offset).collect()
    }
}

/// Serves ranges of the content, but breaks off after this many bytes of the first responses.
fn flaky(cuts: &'static [usize], etag: Option<&'static str>) -> impl Fn(usize, &Request) -> Reply {
    move |number, request| {
        let reply = match request.offset() {
            0 => Reply::new(200, CONTENT),
            offset => Reply::rest_of(CONTENT, offset),
        };
        let reply = match etag {
            Some(etag) => reply.with("etag", etag),
            None => reply,
        };
        cuts.get(number)
            .map_or(reply.clone(), |cut| reply.cut_to(*cut))
    }
}

#[tokio::test]
async fn verified_file_appears_at_the_destination() {
    let setup = Setup::new(flaky(&[], Some(ETAG))).await;
    let request = DownloadRequest {
        size: Some(10),
        checksums: vec![md5(), sha1(), sha256()],
        ..setup.request()
    };

    let file = setup.download(&request).await.unwrap();

    let expected = DownloadedFile {
        path: setup.dest(),
        size: 10,
        sha256: sha256(),
    };
    assert_eq!(file, expected);
    assert_eq!(fs::read(setup.dest()).unwrap(), CONTENT);
    assert_eq!(setup.files(), ["app.apk"]);
    let sent = &setup.server.requests()[0];
    assert_eq!(sent.header("accept-encoding"), Some("identity"));
    assert_eq!(sent.header("range"), None);
}

#[tokio::test]
async fn file_of_unknown_size_is_downloaded() {
    let setup = Setup::with_replies(vec![Reply::without_length(200, CONTENT)]).await;

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!((file.size, file.sha256), (10, sha256()));
}

#[tokio::test]
async fn progress_is_reported() {
    let setup = Setup::new(flaky(&[4], Some(ETAG))).await;
    let events: Arc<Mutex<Vec<Progress>>> = Arc::default();
    let callback: ProgressCallback = Arc::new({
        let events = Arc::clone(&events);
        move |progress| events.lock().unwrap().push(progress)
    });

    download(&client(&config("")), &setup.request(), Some(&callback))
        .await
        .unwrap();

    let events = events.lock().unwrap();
    assert!(events.iter().all(|progress| progress.total == Some(10)));
    let downloaded: Vec<_> = events.iter().map(|progress| progress.downloaded).collect();
    assert!(downloaded.is_sorted(), "{downloaded:?}");
    assert_eq!(downloaded.first(), Some(&0));
    assert_eq!(downloaded.last(), Some(&10));
    assert!(downloaded.contains(&4), "{downloaded:?}");
}

#[tokio::test]
async fn existing_file_is_kept_unless_overwriting_is_requested() {
    let setup = Setup::new(flaky(&[], None)).await;
    fs::write(setup.dest(), "mine").unwrap();

    let result = setup.download(&setup.request()).await;

    assert!(
        matches!(&result, Err(Error::AlreadyExists(path)) if *path == setup.dest()),
        "{result:?}"
    );
    assert_eq!(fs::read(setup.dest()).unwrap(), b"mine");
    assert_eq!(setup.files(), ["app.apk"]);
    assert!(setup.server.requests().is_empty());

    let request = DownloadRequest {
        overwrite: true,
        ..setup.request()
    };
    setup.download(&request).await.unwrap();
    assert_eq!(fs::read(setup.dest()).unwrap(), CONTENT);
    assert_eq!(setup.files(), ["app.apk"]);
}

#[tokio::test]
async fn file_that_appears_during_the_download_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("app.apk");
    let setup = Setup {
        server: Server::start({
            let dest = dest.clone();
            move |_, _| {
                fs::write(&dest, "mine").unwrap();
                Reply::new(200, CONTENT).with("etag", ETAG)
            }
        })
        .await,
        dir,
    };

    let result = setup.download(&setup.request()).await;

    assert!(matches!(result, Err(Error::AlreadyExists(_))), "{result:?}");
    assert_eq!(fs::read(dest).unwrap(), b"mine");
    assert_eq!(setup.files(), ["app.apk"]);
}

#[tokio::test]
async fn failed_overwriting_keeps_the_old_file() {
    let setup = Setup::new(flaky(&[], None)).await;
    fs::write(setup.dest(), "mine").unwrap();
    let request = DownloadRequest {
        checksums: vec![Checksum::Md5([0; 16])],
        overwrite: true,
        ..setup.request()
    };

    setup.download(&request).await.unwrap_err();

    assert_eq!(fs::read(setup.dest()).unwrap(), b"mine");
    assert_eq!(setup.files(), ["app.apk"]);
}

#[tokio::test]
async fn every_checksum_is_verified() {
    for wrong in [
        Checksum::Sha256([0; 32]),
        Checksum::Sha1([0; 20]),
        Checksum::Md5([0; 16]),
    ] {
        let setup = Setup::new(flaky(&[], Some(ETAG))).await;
        let request = DownloadRequest {
            checksums: vec![sha256(), sha1(), md5(), wrong],
            ..setup.request()
        };

        let result = setup.download(&request).await;

        let Err(Error::ChecksumMismatch { expected, actual }) = result else {
            panic!("{result:?}");
        };
        assert_eq!(expected, wrong);
        assert!([sha256(), sha1(), md5()].contains(&actual));
        assert_eq!(actual.algorithm(), wrong.algorithm());
        assert!(setup.files().is_empty());
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[tokio::test]
async fn size_must_be_the_expected_one() {
    let cases = [
        (Reply::new(200, CONTENT), 9, 10),
        (Reply::new(200, CONTENT), 11, 10),
        (Reply::without_length(200, CONTENT), 9, 10),
        (Reply::without_length(200, CONTENT), 11, 10),
    ];
    for (reply, size, sent) in cases {
        let setup = Setup::with_replies(vec![reply.with("etag", ETAG)]).await;
        let request = DownloadRequest {
            size: Some(size),
            ..setup.request()
        };

        let result = setup.download(&request).await;

        let Err(Error::SizeMismatch { expected, actual }) = result else {
            panic!("{result:?}");
        };
        assert_eq!((expected, actual), (size, sent));
        assert!(setup.files().is_empty());
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[tokio::test]
async fn too_large_file_is_refused() {
    let reply = Reply::without_length(200, "").with("content-length", MAX_SIZE + 1);
    let setup = Setup::with_replies(vec![reply]).await;

    let result = setup.download(&setup.request()).await;

    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    assert!(setup.files().is_empty());
}

#[tokio::test]
async fn truncated_response_is_an_error() {
    let setup = Setup::with_replies(vec![Reply::new(200, CONTENT).cut_to(4)]).await;

    let error = setup.download(&setup.request()).await.unwrap_err();

    assert_eq!(error.to_string(), "the response broke off");
    assert_eq!(setup.offsets(), [0, 0, 0, 0]);
    assert!(setup.files().is_empty(), "nothing can continue this");
}

#[tokio::test]
async fn interrupted_download_goes_on_where_it_stopped() {
    let setup = Setup::new(flaky(&[4, 3], Some(ETAG))).await;

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!((file.size, file.sha256), (10, sha256()));
    assert_eq!(setup.offsets(), [0, 4, 7]);
    let requests = setup.server.requests();
    assert_eq!(requests[1].header("if-range"), Some(ETAG));
}

#[tokio::test]
async fn server_may_send_less_than_the_requested_range() {
    let whole = Reply::new(200, CONTENT).with("etag", ETAG);
    let short = Reply::new(206, &CONTENT[4..7]).with("content-range", "bytes 4-6/10");
    let rest = Reply::rest_of(CONTENT, 7);
    let replies = vec![
        whole.cut_to(4),
        short.with("etag", ETAG),
        rest.with("etag", ETAG),
    ];
    let setup = Setup::with_replies(replies).await;

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!((file.size, file.sha256), (10, sha256()));
    assert_eq!(setup.offsets(), [0, 4, 7]);
}

#[tokio::test]
async fn progress_renews_the_retries() {
    let setup = Setup::new(flaky(&[1, 1, 1, 1, 1, 1, 1, 1], Some(ETAG))).await;

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!(file.sha256, sha256());
    assert_eq!(setup.server.requests().len(), 9);
}

#[tokio::test]
async fn overloaded_server_is_asked_again() {
    for status in [429, 503] {
        let busy = Reply::new(status, "").with("retry-after", 0);
        let setup = Setup::with_replies(vec![busy, Reply::new(200, CONTENT)]).await;

        let file = setup.download(&setup.request()).await.unwrap();

        assert_eq!(file.sha256, sha256());
        assert_eq!(setup.server.requests().len(), 2);
    }
}

#[tokio::test]
async fn missing_file_leaves_nothing_behind() {
    let setup = Setup::with_replies(vec![Reply::new(404, "no")]).await;

    let result = setup.download(&setup.request()).await;

    assert!(
        matches!(
            result,
            Err(Error::Http {
                status: Some(404),
                ..
            })
        ),
        "{result:?}"
    );
    assert!(setup.files().is_empty());
    assert_eq!(setup.server.requests().len(), 1);
}

/// Leaves the first four bytes in the partial file.
async fn interrupt(setup: &Setup, request: &DownloadRequest) {
    let result = setup.download(request).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(fs::read(setup.part()).unwrap(), CONTENT[..4]);
    assert_eq!(setup.files(), ["app.apk.part", "app.apk.part.info"]);
}

/// Breaks off after four bytes, answers `503` until the retries are used up, and then works.
fn interrupted_run(etag: Option<&'static str>) -> impl Fn(usize, &Request) -> Reply {
    let works = flaky(&[4], etag);
    move |number, request| match number {
        1..=4 => Reply::new(503, ""),
        _ => works(number, request),
    }
}

#[tokio::test]
async fn next_run_continues_with_an_etag() {
    let setup = Setup::new(interrupted_run(Some(ETAG))).await;
    interrupt(&setup, &setup.request()).await;
    let info = fs::read_to_string(setup.dir.path().join("app.apk.part.info")).unwrap();
    assert!(!info.contains("app.apk") && !info.contains("secret"));

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!((file.size, file.sha256), (10, sha256()));
    assert_eq!(fs::read(setup.dest()).unwrap(), CONTENT);
    assert_eq!(setup.files(), ["app.apk"]);
    let last = setup.server.requests().pop().unwrap();
    assert_eq!((last.offset(), last.header("if-range")), (4, Some(ETAG)));
}

#[tokio::test]
async fn next_run_continues_with_the_same_checksums_from_anywhere() {
    let setup = Setup::new(interrupted_run(None)).await;
    let request = DownloadRequest {
        checksums: vec![sha1()],
        ..setup.request()
    };
    interrupt(&setup, &request).await;

    let mirror = setup.request_for(&setup.server.url("/mirror/app.apk"));
    let request = DownloadRequest {
        checksums: vec![sha1()],
        ..mirror
    };
    let file = setup.download(&request).await.unwrap();

    assert_eq!(file.sha256, sha256());
    let last = setup.server.requests().pop().unwrap();
    assert_eq!((last.offset(), last.header("if-range")), (4, None));
}

#[tokio::test]
async fn etag_does_not_cover_what_another_source_appended() {
    let setup = Setup::new(|number, request| match (number, request.offset()) {
        (1..=4 | 6..=9, _) => Reply::new(503, ""),
        (0, _) => Reply::new(200, CONTENT).with("etag", ETAG).cut_to(4),
        (5, 4) => Reply::rest_of(b"0123xxxxxx", 4).cut_to(2),
        (_, offset) => Reply::rest_of(CONTENT, offset).with("etag", ETAG),
    })
    .await;
    let with_checksum = |path| DownloadRequest {
        checksums: vec![sha256()],
        ..setup.request_for(&setup.server.url(path))
    };
    interrupt(&setup, &with_checksum("/app.apk")).await;
    setup
        .download(&with_checksum("/mirror/app.apk"))
        .await
        .unwrap_err();
    assert_eq!(fs::read(setup.part()).unwrap(), b"0123xx");

    // Without a checksum nothing would reveal the bytes of the mirror.
    let request = setup.request_for(&setup.server.url("/app.apk"));
    let result = setup.download(&request).await;

    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    let last = setup.server.requests().pop().unwrap();
    assert_eq!(last.header("range"), None);
}

#[tokio::test]
async fn next_run_starts_anew_for_another_file() {
    for (path, checksums) in [
        ("/other.apk?token=secret", vec![]),
        ("/app.apk?token=other", vec![]),
        ("/other.apk", vec![sha256()]),
    ] {
        let setup = Setup::new(interrupted_run(Some(ETAG))).await;
        interrupt(&setup, &setup.request()).await;

        // An ETag is only unique for its URL, so it doesn't prove that the file is the same.
        let request = DownloadRequest {
            checksums,
            ..setup.request_for(&setup.server.url(path))
        };
        let file = setup.download(&request).await.unwrap();

        assert_eq!(file.sha256, sha256());
        assert_eq!(setup.offsets().last(), Some(&0));
    }
}

#[tokio::test]
async fn mismatch_after_continuing_removes_the_partial_file() {
    let setup = Setup::new(interrupted_run(None)).await;
    let request = DownloadRequest {
        checksums: vec![sha256()],
        ..setup.request()
    };
    interrupt(&setup, &request).await;
    fs::write(setup.part(), "xxxx").unwrap();

    let result = setup.download(&request).await;

    assert!(
        matches!(result, Err(Error::ChecksumMismatch { .. })),
        "{result:?}"
    );
    assert_eq!(setup.offsets().last(), Some(&4));
    assert!(setup.files().is_empty());
}

#[tokio::test]
async fn server_that_ignores_the_range_starts_anew() {
    let whole = || Reply::new(200, CONTENT).with("etag", ETAG);
    let setup = Setup::with_replies(vec![whole().cut_to(4), whole()]).await;

    let file = setup.download(&setup.request()).await.unwrap();

    assert_eq!((file.size, file.sha256), (10, sha256()));
    assert_eq!(setup.offsets(), [0, 4]);
}

#[tokio::test]
async fn unusable_range_starts_anew() {
    let unusable = [
        Reply::new(416, "").with("content-range", "bytes */4"),
        Reply::rest_of(CONTENT, 3).with("etag", ETAG),
        Reply::rest_of(CONTENT, 4).with("etag", "\"v2\""),
        Reply::rest_of(CONTENT, 4).with("etag", "W/\"v1\""),
        Reply::rest_of(CONTENT, 4),
        Reply::new(206, &CONTENT[4..]),
        Reply::new(206, &CONTENT[4..]).with("content-range", "bytes 4-9/*"),
        Reply::new(206, &CONTENT[4..]).with("content-range", "bytes 4"),
        Reply::new(206, &CONTENT[4..]).with("content-range", "4-9/10"),
    ];
    for reply in unusable {
        let whole = Reply::new(200, CONTENT).with("etag", ETAG);
        let setup = Setup::with_replies(vec![whole.clone().cut_to(4), reply, whole]).await;

        let file = setup.download(&setup.request()).await.unwrap();

        assert_eq!((file.size, file.sha256), (10, sha256()));
        assert_eq!(setup.offsets(), [0, 4, 0]);
    }
}

#[tokio::test]
async fn weak_etag_proves_nothing() {
    let setup = Setup::new(flaky(&[4], Some("W/\"v1\""))).await;

    setup.download(&setup.request()).await.unwrap();

    assert_eq!(setup.offsets(), [0, 0]);
}

#[tokio::test]
async fn response_that_is_not_the_file_is_refused() {
    for reply in [
        Reply::new(200, CONTENT).with("content-encoding", "gzip"),
        Reply::rest_of(CONTENT, 0),
        Reply::without_length(204, ""),
        Reply::new(304, ""),
    ] {
        let setup = Setup::with_replies(vec![reply]).await;

        let result = setup.download(&setup.request()).await;

        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
        assert!(setup.files().is_empty());
    }
}

/// `CONTENT` in each encoding that HTTP has, without the compression itself: all of them can also store
/// data as it is.
fn encoded() -> [(&'static str, Vec<u8>); 4] {
    let len = u32::try_from(CONTENT.len()).unwrap();
    let small = u8::try_from(len).unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Compression::none());
    gzip.write_all(CONTENT).unwrap();
    let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), Compression::none());
    deflate.write_all(CONTENT).unwrap();
    // A stored block, and an empty one that ends the stream.
    let brotli = [
        &((len - 1) << 4 | 1 << 20).to_le_bytes()[..3],
        CONTENT,
        &[3],
    ]
    .concat();
    // The header of the frame with the size of the content, and that of a last block that is stored.
    let block = &(len << 3 | 1).to_le_bytes()[..3];
    let zstd = [&[0x28, 0xb5, 0x2f, 0xfd, 0x20, small], block, CONTENT].concat();
    [
        ("gzip", gzip.finish().unwrap()),
        ("deflate", deflate.finish().unwrap()),
        ("br", brotli),
        ("zstd", zstd),
    ]
}

/// Other crates can make reqwest able to unpack each of these.
#[tokio::test]
async fn file_that_was_compressed_in_transit_is_refused() {
    for (encoding, body) in encoded() {
        let reply = Reply::new(200, body).with("content-encoding", encoding);
        let setup = Setup::with_replies(vec![reply]).await;

        let result = setup.download(&setup.request()).await;

        let message = result.unwrap_err().to_string();
        assert!(message.contains("compressed"), "{encoding}: {message}");
        assert!(setup.files().is_empty());
    }
}

#[tokio::test]
async fn partial_file_of_another_program_is_kept() {
    let setup = Setup::new(flaky(&[], None)).await;
    fs::write(setup.part(), "mine").unwrap();

    let result = setup.download(&setup.request()).await;

    assert!(
        matches!(&result, Err(Error::AlreadyExists(path)) if *path == setup.part()),
        "{result:?}"
    );
    assert_eq!(fs::read(setup.part()).unwrap(), b"mine");
    assert_eq!(setup.files(), ["app.apk.part"]);
}

#[tokio::test]
async fn information_of_another_program_is_kept() {
    let source = sha256();
    for info in [
        b"mine".to_vec(),
        b"\xff\n\n".to_vec(),
        format!("{source}").into_bytes(),
        format!("{source}\n\nno checksum").into_bytes(),
    ] {
        let setup = Setup::new(flaky(&[], None)).await;
        let path = setup.dir.path().join("app.apk.part.info");
        fs::write(&path, &info).unwrap();

        let result = setup.download(&setup.request()).await;

        assert!(
            matches!(&result, Err(Error::AlreadyExists(found)) if *found == path),
            "{result:?}"
        );
        assert_eq!(fs::read(path).unwrap(), info);
        assert_eq!(setup.files(), ["app.apk.part.info"]);
    }
}

#[tokio::test]
async fn emptied_information_starts_anew() {
    let setup = Setup::new(interrupted_run(Some(ETAG))).await;
    interrupt(&setup, &setup.request()).await;
    fs::write(setup.dir.path().join("app.apk.part.info"), "").unwrap();

    setup.download(&setup.request()).await.unwrap();

    assert_eq!(setup.offsets().last(), Some(&0));
}

/// Downloads while somebody replaces the partial file before the server answers with `status`.
#[cfg(unix)]
async fn download_with_replaced_part(status: u16) -> (Setup, Result<DownloadedFile>) {
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("app.apk.part");
    let server = Server::start(move |_, _| {
        fs::remove_file(&part).unwrap();
        fs::write(&part, "mine").unwrap();
        Reply::new(status, CONTENT)
    })
    .await;
    let setup = Setup { dir, server };
    let result = setup.download(&setup.request()).await;
    (setup, result)
}

#[cfg(unix)]
#[tokio::test]
async fn replaced_partial_file_is_neither_published_nor_removed() {
    let (setup, result) = download_with_replaced_part(200).await;
    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert!(!setup.dest().exists());
    assert_eq!(fs::read(setup.part()).unwrap(), b"mine");

    let (setup, result) = download_with_replaced_part(404).await;
    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    assert_eq!(fs::read(setup.part()).unwrap(), b"mine");
}

#[tokio::test]
async fn complete_partial_file_is_not_requested_again() {
    let setup = Setup::new(flaky(&[], None)).await;
    let request = DownloadRequest {
        size: Some(10),
        checksums: vec![sha1()],
        ..setup.request()
    };
    fail_to_publish(&setup, &request).await;

    let events: Arc<Mutex<Vec<Progress>>> = Arc::default();
    let callback: ProgressCallback = Arc::new({
        let events = Arc::clone(&events);
        move |progress| events.lock().unwrap().push(progress)
    });
    let file = download(&client(&config("")), &request, Some(&callback)).await;

    let file = file.unwrap();
    assert_eq!((file.size, file.sha256), (10, sha256()));
    assert_eq!(setup.files(), ["app.apk"]);
    assert_eq!(setup.server.requests().len(), 1);
    let complete = Progress {
        downloaded: 10,
        total: Some(10),
    };
    assert_eq!(*events.lock().unwrap(), [complete]);
}

#[tokio::test]
async fn complete_partial_file_without_checksums_may_be_outdated() {
    let outdated = Reply::new(200, "0123456789").with("etag", "\"old\"");
    let current = Reply::new(200, CONTENT).with("etag", ETAG);
    let setup = Setup::with_replies(vec![outdated, current]).await;
    let request = DownloadRequest {
        size: Some(10),
        ..setup.request()
    };
    fail_to_publish(&setup, &request).await;

    let file = setup.download(&request).await.unwrap();

    assert_eq!(file.sha256, sha256());
    let last = setup.server.requests().pop().unwrap();
    assert_eq!(last.header("if-range"), Some("\"old\""));
}

/// Downloads everything, but a directory that appears at the destination meanwhile keeps the file
/// from being renamed.
async fn fail_to_publish(setup: &Setup, request: &DownloadRequest) {
    let request = DownloadRequest {
        overwrite: true,
        ..request.clone()
    };
    let dest = setup.dest();
    let obstruct: ProgressCallback = Arc::new(move |_| fs::create_dir_all(&dest).unwrap());
    let result = download(&client(&config("")), &request, Some(&obstruct)).await;
    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    fs::remove_dir(setup.dest()).unwrap();
    assert_eq!(setup.files(), ["app.apk.part", "app.apk.part.info"]);
}

#[tokio::test]
async fn checksums_make_up_for_a_missing_etag() {
    let whole = Reply::new(200, CONTENT).with("etag", ETAG);
    let other = Reply::rest_of(CONTENT, 4).with("etag", "\"v2\"");
    for (rest, offsets) in [
        (Reply::rest_of(CONTENT, 4), &[0, 4][..]),
        (other, &[0, 4, 0]),
    ] {
        let replies = vec![whole.clone().cut_to(4), rest, whole.clone()];
        let setup = Setup::with_replies(replies).await;
        let request = DownloadRequest {
            checksums: vec![sha1()],
            ..setup.request()
        };

        let file = setup.download(&request).await.unwrap();

        assert_eq!(file.sha256, sha256());
        assert_eq!(setup.offsets(), offsets);
    }
}

#[tokio::test]
async fn two_downloads_do_not_write_to_the_same_file() {
    let slow = Reply::new(200, CONTENT).after(Duration::from_millis(200));
    let setup = Setup::with_replies(vec![slow]).await;
    let request = setup.request();

    let (first, second) = tokio::join!(setup.download(&request), async {
        while !setup.part().exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        setup.download(&request).await
    });

    first.unwrap();
    assert!(matches!(second, Err(Error::Io { .. })), "{second:?}");
    assert_eq!(fs::read(setup.dest()).unwrap(), CONTENT);
    assert_eq!(setup.server.requests().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn links_are_not_followed() {
    let setup = Setup::new(flaky(&[], None)).await;
    let victim = setup.dir.path().join("victim");
    fs::write(&victim, "").unwrap();
    std::os::unix::fs::symlink(&victim, setup.part()).unwrap();

    let result = setup.download(&setup.request()).await;

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert_eq!(fs::read(&victim).unwrap(), b"");

    fs::remove_file(setup.part()).unwrap();
    let info = setup.dir.path().join("app.apk.part.info");
    std::os::unix::fs::symlink(&victim, info).unwrap();
    setup.download(&setup.request()).await.unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"");
}

#[tokio::test]
async fn missing_directory_is_reported() {
    let setup = Setup::new(flaky(&[], None)).await;
    let request = DownloadRequest {
        dest: setup.dir.path().join("missing").join("app.apk"),
        ..setup.request()
    };

    let result = setup.download(&request).await;

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert!(setup.server.requests().is_empty());
}

#[tokio::test]
async fn directory_is_not_overwritten() {
    let setup = Setup::new(flaky(&[], None)).await;
    fs::create_dir(setup.dest()).unwrap();
    fs::write(setup.dest().join("file"), "mine").unwrap();
    let request = DownloadRequest {
        overwrite: true,
        ..setup.request()
    };

    let result = setup.download(&request).await;

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert_eq!(setup.files(), ["app.apk"]);
    assert!(setup.server.requests().is_empty());
    assert_eq!(fs::read(setup.dest().join("file")).unwrap(), b"mine");
}

#[tokio::test]
async fn file_is_inspected_before_it_gets_to_the_destination() {
    let apk = Apk::default().build();
    let setup = Setup::with_replies(vec![Reply::new(200, apk.clone())]).await;
    let mut pending = Pending::open(setup.request()).await.unwrap();
    pending.fetch(&client(&config("")), None).await.unwrap();

    let package = pending.inspect(ArtifactKind::Apk).await.unwrap();

    assert_eq!(package.package_id.as_str(), "org.example.app");
    assert_eq!(setup.files(), ["app.apk.part", "app.apk.part.info"]);
    let second = Pending::open(setup.request()).await;
    assert!(second.is_err(), "it isn't locked anymore");
    pending.publish().unwrap();
    assert_eq!(setup.files(), ["app.apk"]);
    // It stays locked until then, and nobody else can read a locked file on Windows.
    drop(pending);
    assert!(fs::read(setup.dest()).unwrap() == apk);
}

#[tokio::test]
async fn published_file_is_removed_again_unless_it_was_replaced() {
    let setup = Setup::new(flaky(&[], None)).await;
    for is_replaced in [false, true] {
        let mut pending = Pending::open(setup.request()).await.unwrap();
        pending.fetch(&client(&config("")), None).await.unwrap();
        pending.publish().unwrap();
        if is_replaced {
            fs::remove_file(setup.dest()).unwrap();
            fs::write(setup.dest(), "mine").unwrap();
        }

        pending.unpublish();

        assert_eq!(setup.dest().exists(), is_replaced);
    }
    assert_eq!(fs::read(setup.dest()).unwrap(), b"mine");
    assert_eq!(setup.files(), ["app.apk"]);
}

#[test]
fn request_for_an_artifact_checks_what_the_store_says() {
    let artifact = DownloadArtifact {
        kind: ArtifactKind::Apk,
        name: None,
        url: DownloadUrl::parse("https://store.example/app.apk").unwrap(),
        size: Some(10),
        checksums: vec![sha256()],
    };

    let request = DownloadRequest::for_artifact(&artifact, "app.apk");

    assert_eq!(request.url, artifact.url);
    assert_eq!(request.size, artifact.size);
    assert_eq!(request.checksums, artifact.checksums);
    assert_eq!(request.dest, PathBuf::from("app.apk"));
    assert!(!request.overwrite);
}
