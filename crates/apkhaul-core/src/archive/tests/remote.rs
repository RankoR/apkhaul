use std::sync::Arc;

use super::{app, manifest};
use crate::archive::{Abis, matching_abis, remote_abis, remote_abis_of_artifacts};
use crate::model::{Abi, ArtifactKind, DownloadArtifact, DownloadUrl};
use crate::tests::server::{Reply, Request, Server, client, config, part, range};
use crate::tests::zip::Zip;
use crate::{Error, Result};

async fn ask(server: &Server) -> Result<Option<Abis>> {
    let url = DownloadUrl::parse(server.url("/app.apk").as_str()).unwrap();
    // Adapters need a future that can move between threads.
    tokio::spawn(async move { remote_abis(&client(&config("")), &url).await })
        .await
        .unwrap()
}

/// Asks about an archive and returns the number of requests too.
async fn abis_of(zip: &Zip) -> (Result<Option<Abis>>, usize) {
    let content = zip.build();
    let server = Server::start(move |_, request| part(&content, request)).await;
    let result = ask(&server).await;
    let requests = server.requests();
    for request in &requests {
        assert_eq!(request.header("accept-encoding"), Some("identity"));
    }
    (result, requests.len())
}

fn found(result: Result<Option<Abis>>) -> Vec<Abi> {
    result.unwrap().unwrap().iter().collect()
}

#[tokio::test]
async fn small_apk_needs_one_request() {
    let apk = app(None)
        .stored("lib/x86/liba.so", "")
        .stored("lib/arm64-v8a/liba.so", "");

    let (result, requests) = abis_of(&apk).await;

    assert_eq!(found(result), [Abi::Arm64V8a, Abi::X86]);
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn only_the_directory_of_a_large_apk_is_requested() {
    // The directory alone is longer than what the first request asks for.
    let apk = (0..2000).fold(app(None).stored("lib/x86/liba.so", ""), |apk, number| {
        apk.stored(format!("res/{number}.xml"), vec![0; 100])
    });
    let content: Arc<[u8]> = apk.build().into();
    let server = Server::start({
        let content = Arc::clone(&content);
        move |_, request| part(&content, request)
    })
    .await;

    assert_eq!(found(ask(&server).await), [Abi::X86]);

    let requests = server.requests();
    let ranges: Vec<_> = requests
        .iter()
        .filter_map(|it| it.header("range"))
        .collect();
    let end = content.len() - 22;
    let start = u32::from_le_bytes(content[end + 16..end + 20].try_into().unwrap());
    let last = content.len() - 65_633 - 1;
    assert_eq!(ranges, ["bytes=-65633", &format!("bytes={start}-{last}")]);
}

#[tokio::test]
async fn apk_without_native_code_has_an_empty_set() {
    let (result, _) = abis_of(&app(None)).await;

    assert_eq!(found(result), []);
}

#[tokio::test]
async fn names_of_the_splits_are_enough() {
    let xapk = Zip::new()
        .stored("manifest.json", "{}")
        .stored("org.example.app.apk", "not read")
        .stored("config.arm64_v8a.apk", "not read")
        .stored("split_config.armeabi_v7a.apk", "not read")
        .stored("config.en.apk", "not read")
        .stored("splits/config.x86.apk", "not read");

    let (result, requests) = abis_of(&xapk).await;

    assert_eq!(found(result), [Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86]);
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn nested_apks_are_looked_into() {
    let base = app(None).stored("lib/x86/liba.so", "").build();
    let feature = app(Some("feature")).stored("lib/x86_64/liba.so", "");
    let xapk = Zip::new()
        .stored("org.example.app.apk", &base)
        .stored("feature.apk", feature.build())
        .stored("config.en.apk", "not read")
        .stored("main.7.org.example.app.obb", vec![0; 100_000]);

    let (result, requests) = abis_of(&xapk).await;
    assert_eq!(found(result), [Abi::X86, Abi::X86_64]);
    assert_eq!(requests, 5);

    let without_code = Zip::new().stored("base.apk", app(None).build());
    let (result, _) = abis_of(&without_code).await;
    assert_eq!(found(result), []);
}

#[tokio::test]
async fn xapk_that_can_not_be_looked_into_is_unknown() {
    let base = app(None).build();
    let many = (0..17).fold(Zip::new(), |xapk, number| {
        xapk.stored(format!("{number}.apk"), &base)
    });
    for xapk in [
        Zip::new().deflated("base.apk", &base),
        Zip::new().stored("config.en.apk", &base),
        many,
    ] {
        let (result, requests) = abis_of(&xapk).await;
        assert_eq!(result.unwrap(), None);
        assert_eq!(requests, 1);
    }
}

#[tokio::test]
async fn server_without_ranges_leaves_the_abis_unknown() {
    let content = app(None).build();
    let len = content.len();
    let range = format!("bytes 0-{}/{len}", len - 1);
    for (reply, what) in [
        // Reading this file would take forever.
        (
            Reply::without_length(200, "").with("content-length", 1_u64 << 40),
            "whole file",
        ),
        (
            Reply::new(200, content.clone()).with("content-range", &range),
            "whole file that claims to be a range",
        ),
        (Reply::new(206, content.clone()), "no range"),
        (
            Reply::new(206, content.clone())
                .with("content-range", format!("bytes 0-{}/*", len - 1)),
            "no size",
        ),
        (
            Reply::new(206, &content[1..])
                .with("content-range", format!("bytes 1-{}/{len}", len - 1)),
            "another range",
        ),
        (
            Reply::new(206, &content[..len - 1])
                .with("content-range", format!("bytes 0-{}/{len}", len - 2)),
            "range that ends too early",
        ),
        (
            Reply::new(206, content.clone())
                .with("content-range", &range)
                .with("content-encoding", "gzip"),
            "compressed",
        ),
        (
            Reply::new(206, [&content[..], b"x"].concat()).with("content-range", &range),
            "too much data",
        ),
    ] {
        let server = Server::start(move |_, _| reply.clone()).await;

        assert_eq!(ask(&server).await.unwrap(), None, "{what}");
        assert_eq!(server.requests().len(), 1, "{what}");
    }
}

/// Like Google's servers.
#[tokio::test]
async fn server_may_refuse_ranges_without_a_start() {
    let small = app(None).stored("lib/x86/liba.so", "");
    let large = (0..2000).fold(small.clone(), |apk, number| {
        apk.stored(format!("res/{number}.xml"), "")
    });
    for (apk, needed) in [(small, 3), (large, 4)] {
        let content = apk.build();
        let server = Server::start(move |_, request| {
            if request.header("range").unwrap().starts_with("bytes=-") {
                return Reply::new(416, "");
            }
            part(&content, request)
        })
        .await;

        assert_eq!(found(ask(&server).await), [Abi::X86]);
        assert_eq!(server.requests().len(), needed);
    }
}

#[tokio::test]
async fn server_that_refuses_all_ranges_leaves_the_abis_unknown() {
    let server = Server::start(|_, _| Reply::new(416, "")).await;

    assert_eq!(ask(&server).await.unwrap(), None);
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn answers_after_a_refusal_must_be_the_requested_parts() {
    let content: Arc<[u8]> = app(None).build().into();
    let len = content.len();
    let first = |last: usize, total: usize| {
        Reply::new(206, &content[..=last]).with("content-range", format!("bytes 0-{last}/{total}"))
    };
    let another = Reply::new(206, &content[1..2]).with("content-range", format!("bytes 1-1/{len}"));
    // Reading this file would take forever.
    let endless = 1_u64 << 40;
    let everything = Reply::without_length(206, "")
        .with("content-length", endless)
        .with(
            "content-range",
            format!("bytes 0-{}/{endless}", endless - 1),
        );
    for (second, third, needed) in [
        (everything, None, 2),
        (another, None, 2),
        (first(0, len), Some(first(len - 1, len + 1)), 3),
        (first(0, len), Some(Reply::new(416, "")), 3),
        (first(0, len), Some(Reply::new(200, "whole file")), 3),
    ] {
        let server = Server::start(move |number, _| match number {
            0 => Reply::new(416, ""),
            1 => second.clone(),
            _ => third.clone().unwrap(),
        })
        .await;

        assert_eq!(ask(&server).await.unwrap(), None);
        assert_eq!(server.requests().len(), needed);
    }
}

#[tokio::test]
async fn server_may_stop_to_support_ranges() {
    let large = (0..2000).fold(app(None), |apk, number| {
        apk.stored(format!("res/{number}.xml"), "")
    });
    // The requests are for the list of files, the header of the nested APK, its end, and its list.
    let xapk = Zip::new()
        .stored("base.apk", large.clone().build())
        .stored("main.obb", vec![0; 100_000]);
    let content: Arc<[u8]> = xapk.build().into();
    for (content, needed) in [(content, 4), (large.build().into(), 2)] {
        for last in 1..=needed {
            for status in [200, 404] {
                let content = Arc::clone(&content);
                let server = Server::start(move |number, request| match number {
                    number if number < last => part(&content, request),
                    _ => Reply::new(status, "whole file"),
                })
                .await;

                let result = ask(&server).await;

                if last == needed {
                    assert_eq!(found(result), []);
                } else if status == 200 {
                    assert_eq!(result.unwrap(), None);
                } else {
                    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
                }
                assert_eq!(server.requests().len(), needed.min(last + 1));
            }
        }
    }
}

#[tokio::test]
async fn later_answer_must_be_the_requested_part() {
    let apk = (0..2000).fold(app(None), |apk, number| {
        apk.stored(format!("res/{number}.xml"), "")
    });
    let content: Arc<[u8]> = apk.build().into();
    // The same length from the beginning of the file, and the right part of a longer file
    for (from_beginning, growth) in [(true, 0), (false, 1)] {
        let content = Arc::clone(&content);
        let server = Server::start(move |number, request| {
            if number == 0 {
                return part(&content, request);
            }
            let (mut start, mut last) = range(&content, request);
            if from_beginning {
                (start, last) = (0, last - start);
            }
            let size = content.len() + growth;
            Reply::new(206, &content[start..=last])
                .with("content-range", format!("bytes {start}-{last}/{size}"))
        })
        .await;

        assert_eq!(ask(&server).await.unwrap(), None);
        assert_eq!(server.requests().len(), 2);
    }
}

#[tokio::test]
async fn malformed_part_of_an_xapk_is_an_error() {
    let xapk = Zip::new().stored("base.apk", app(None).build()).build();
    let directory = xapk.windows(4).rposition(|data| data == b"PK\x01\x02");
    let directory = directory.unwrap();
    for (position, what) in [
        (0, "local header"),
        (directory, "list of files"),
        (directory + 45, "place of the APK"),
    ] {
        let mut damaged = xapk.clone();
        damaged[position] ^= 0x40;
        let server = Server::start(move |_, request| part(&damaged, request)).await;
        let result = ask(&server).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{what}: {result:?}");
    }
}

#[tokio::test]
async fn incomplete_answer_is_requested_again() {
    let content = app(None).build();
    let server = Server::start(move |number, request| match number {
        0 => Reply::hang_up(),
        1 => part(&content, request).cut_to(5),
        2 => {
            let len = content.len();
            let range = format!("bytes 0-{}/{len}", len - 1);
            Reply::new(206, &content[1..]).with("content-range", range)
        }
        _ => part(&content, request),
    })
    .await;

    assert_eq!(found(ask(&server).await), []);
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn failed_request_is_an_error() {
    // Only 200 can stand for the whole file.
    for status in [202, 204, 304, 404, 503] {
        let server = Server::start(move |_, _| Reply::new(status, "")).await;
        let result = ask(&server).await;
        assert!(
            matches!(result, Err(Error::Http { status: Some(found), .. }) if found == status),
            "{status}: {result:?}"
        );
    }

    let server = Server::start(|_, _| Reply::new(401, "")).await;
    let result = ask(&server).await;
    assert!(matches!(result, Err(Error::AuthRequired(_))), "{result:?}");

    let server = Server::start(|_, _| Reply::new(429, "")).await;
    let result = ask(&server).await;
    assert!(
        matches!(result, Err(Error::RateLimited { .. })),
        "{result:?}"
    );

    let blocked = Reply::new(403, "<html>").with("cf-mitigated", "challenge");
    let server = Server::start(move |_, _| blocked.clone()).await;
    let result = ask(&server).await;
    assert!(matches!(result, Err(Error::BlockedByAntiBot)), "{result:?}");
}

#[tokio::test]
async fn malformed_files_are_errors() {
    let server = Server::start(|_, request| part(b"<html>", request)).await;
    let result = ask(&server).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");

    let (result, _) = abis_of(&Zip::new().stored("readme.txt", "")).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");

    let nested = Zip::new().stored("base.apk", "text");
    let error = abis_of(&nested).await.0.unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(error.to_string().contains("\"base.apk\""), "{error}");

    let not_an_apk = Zip::new().stored("base.apk", Zip::new().stored("a", "").build());
    let (result, _) = abis_of(&not_an_apk).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");

    // The central directory begins at the end of the address space.
    let mut overflow = Zip::new().zip64().build();
    overflow[48..56].copy_from_slice(&u64::MAX.to_le_bytes());
    let server = Server::start(move |_, request| part(&overflow, request)).await;
    let result = ask(&server).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
}

#[tokio::test]
async fn code_for_an_unknown_abi_is_an_error() {
    let apk = Zip::new()
        .stored("AndroidManifest.xml", manifest(None))
        .stored("lib/loongarch64/liba.so", "");

    // The name of a split for it doesn't look like one for an ABI.
    let xapk = Zip::new()
        .stored("base.apk", app(None).build())
        .stored("config.loongarch64.apk", apk.build());
    let (result, _) = abis_of(&xapk).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

    let (result, _) = abis_of(&apk).await;

    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

fn artifact(kind: ArtifactKind, name: &str, server: &Server, path: &str) -> DownloadArtifact {
    DownloadArtifact {
        kind,
        name: (!name.is_empty()).then(|| name.into()),
        url: DownloadUrl::parse(server.url(path).as_str()).unwrap(),
        size: None,
        checksums: Vec::new(),
    }
}

/// Asks about APKs that are files of their own. The names are those of the splits.
async fn abis_of_files(files: Vec<(&'static str, Zip)>) -> (Result<Vec<Abi>>, usize) {
    let names: Vec<_> = files.iter().map(|(name, _)| *name).collect();
    let contents: Vec<_> = files.iter().map(|(_, zip)| zip.build()).collect();
    let server = Server::start(move |_, request| {
        let index: usize = request.line.rsplit('/').next().unwrap().parse().unwrap();
        part(&contents[index], request)
    })
    .await;
    let mut artifacts: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let kind = match *name {
                "" => ArtifactKind::Apk,
                _ => ArtifactKind::SplitApk,
            };
            artifact(kind, name, &server, &format!("/{index}"))
        })
        .collect();
    // Has no code, whatever its name is.
    artifacts.push(artifact(
        ArtifactKind::Obb,
        "config.x86_64",
        &server,
        "/obb",
    ));
    let result = remote_abis_of_artifacts(&client(&config("")), &artifacts).await;
    (result, server.requests().len())
}

#[tokio::test]
async fn split_for_an_abi_answers_for_separate_files() {
    let (result, requests) =
        abis_of_files(vec![("", app(None)), ("config.arm64_v8a", Zip::new())]).await;

    assert_eq!(result.unwrap(), [Abi::Arm64V8a]);
    assert_eq!(requests, 0);
}

#[tokio::test]
async fn separate_files_that_may_have_code_are_looked_into() {
    let (result, requests) = abis_of_files(vec![
        ("", app(None).stored("lib/x86/liba.so", "")),
        ("feature", app(None).stored("lib/arm64-v8a/liba.so", "")),
        ("config.en", Zip::new()),
        ("config.xxhdpi", Zip::new()),
    ])
    .await;

    assert_eq!(result.unwrap(), [Abi::Arm64V8a, Abi::X86]);
    assert_eq!(requests, 2);
}

#[tokio::test]
async fn too_many_separate_files_are_not_looked_into() {
    for (count, expected) in [(16, Some(16)), (17, None)] {
        let (result, requests) = abis_of_files(vec![("feature", app(None)); count]).await;

        let abis = expected.map(|_| Abi::Universal);
        assert_eq!(result.unwrap(), Vec::from_iter(abis));
        assert_eq!(requests, expected.unwrap_or(0));
    }
}

#[tokio::test]
async fn separate_file_without_ranges_leaves_the_abis_unknown() {
    let server = Server::start(|_, _| Reply::new(200, "whole file")).await;
    let file = artifact(ArtifactKind::Apk, "", &server, "/");

    let result = remote_abis_of_artifacts(&client(&config("")), &[file]).await;

    assert_eq!(result.unwrap(), []);
}

/// Checks an APK with code for ARM against these ABIs, and returns the number of requests too.
async fn matching(
    requested: &[Abi],
    reply: impl Fn(&[u8], &Request) -> Reply + Send + Sync + 'static,
) -> (Result<Vec<Abi>>, usize) {
    let apk = app(None)
        .stored("lib/arm64-v8a/liba.so", "")
        .stored("lib/armeabi-v7a/liba.so", "");
    let content = apk.build();
    let server = Server::start(move |_, request| reply(&content, request)).await;
    let url = DownloadUrl::parse(server.url("/app.apk").as_str()).unwrap();
    let app_id = "org.example.app".parse().unwrap();

    let result = matching_abis(&client(&config("")), &app_id, requested, &url).await;
    (result, server.requests().len())
}

#[tokio::test]
async fn build_must_run_on_a_requested_abi() {
    let (result, _) = matching(&[Abi::X86, Abi::ArmeabiV7a], part).await;
    assert_eq!(result.unwrap(), [Abi::Arm64V8a, Abi::ArmeabiV7a]);

    for abis in [vec![Abi::X86, Abi::X86_64], vec![Abi::Universal]] {
        let (result, _) = matching(&abis, part).await;
        let Err(Error::ArchNotAvailable { package, requested }) = result else {
            panic!("{result:?}");
        };
        assert_eq!(package.as_str(), "org.example.app");
        assert_eq!(requested, abis);
    }
}

#[tokio::test]
async fn build_without_native_code_runs_on_every_requested_abi() {
    let content = app(None).build();
    for abi in [Abi::X86, Abi::Universal] {
        let content = content.clone();
        let (result, _) = matching(&[abi], move |_, request| part(&content, request)).await;
        assert_eq!(result.unwrap(), [Abi::Universal]);
    }
}

#[tokio::test]
async fn any_abi_matches_without_a_request() {
    let (result, requests) = matching(&[], part).await;

    assert_eq!(result.unwrap(), []);
    assert_eq!(requests, 0);
}

#[tokio::test]
async fn abis_that_stay_unknown_do_not_match() {
    let (result, _) = matching(&[Abi::Arm64V8a], |content, _| Reply::new(200, content)).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

    let (result, _) = matching(&[Abi::Arm64V8a], |_, _| Reply::new(403, "")).await;
    let status = Some(403);
    assert!(matches!(result, Err(Error::Http { status: it, .. }) if it == status));
}
