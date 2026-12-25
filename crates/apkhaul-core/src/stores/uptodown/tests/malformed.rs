//! Answers that aren't what the adapter expects.

use serde_json::{Value, json};

use super::{
    APP, ARM32, ARM64, PACKAGE, Shop, abis, all, apk, code, count, failure, file_url, name,
    package, sdk, sha256, success, variants,
};
use crate::Error;
use crate::model::{Abi, ResolveQuery};
use crate::store::Store;
use crate::tests::server::Reply;

/// Neither the store's text nor a URL may get into a message.
fn assert_harmless(error: &Error) {
    let text = format!("{error} {error:?}");
    assert!(!text.contains("secret"), "{text}");
    assert!(!text.contains("example.org"), "{text}");
}

#[tokio::test]
async fn malformed_file_is_an_error() {
    let edits: [fn(&mut Value); 13] = [
        |entry| entry["sha256"] = json!(null),
        |entry| entry["sha256"] = json!(""),
        |entry| entry["sha256"] = json!("secret"),
        |entry| entry["sha256"] = json!("0".repeat(40)),
        |entry| entry["sizeInBytes"] = json!(null),
        |entry| entry["sizeInBytes"] = json!(0),
        |entry| entry["sizeInBytes"] = json!(-1),
        |entry| entry["sizeInBytes"] = json!("secret"),
        |entry| entry["fileID"] = json!(null),
        |entry| entry["fileID"] = json!("secret"),
        |entry| entry["fileType"] = json!("secret"),
        |entry| entry["fileType"] = json!(null),
        |entry| {
            entry.as_object_mut().unwrap().remove("sha256");
        },
    ];
    for (number, edit) in edits.into_iter().enumerate() {
        let samples = [
            apk("1.0", 10, &[ARM64]),
            apk("2.0", 20, &[ARM64]).edited(edit),
            apk("2.0", 21, &[ARM32]),
        ];
        let query = sdk(33, abis(&[ARM64]));
        // Neither an older version nor a check less
        let (server, adapter) = Shop::new(&samples).open().await;
        let error = adapter.resolve(&package(), &query).await.unwrap_err();
        assert!(
            matches!(error, Error::Parse(_) | Error::Unsupported(_)),
            "{number}: {error:?}"
        );
        assert_harmless(&error);
        assert_eq!(count(&server, "downloadUrl"), 0);
        let error = adapter.resolve(&package(), &all(query)).await.unwrap_err();
        assert_harmless(&error);

        // The others are still there.
        let result = adapter.resolve(&package(), &code(10, abis(&[]))).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
        let result = adapter.resolve(&package(), &all(abis(&[]))).await;
        assert_eq!(variants(result), [(21, vec![ARM32])]);
        let listed = adapter.list_versions(&package(), &abis(&[])).await.unwrap();
        let codes: Vec<_> = listed.iter().map(|it| it.version_code.unwrap()).collect();
        assert!(codes.starts_with(&[21, 20]), "{number}: {codes:?}");
        assert_eq!(codes.last(), Some(&10));
    }
}

#[tokio::test]
async fn unknown_api_level_hides_nothing() {
    let edits: [fn(&mut Value); 5] = [
        |entry| entry["sdkVersion"] = json!(0),
        |entry| entry["sdkVersion"] = json!(null),
        |entry| entry["sdkVersion"] = json!("26"),
        |entry| entry["sdkVersion"] = json!(-1),
        |entry| entry["sdkVersion"] = json!(1_u64 << 40),
    ];
    for edit in edits {
        let samples = [apk("1.0", 10, &[ARM64]).edited(edit)];
        let query = sdk(30, abis(&[ARM64]));
        let result = Shop::new(&samples).resolve(&query).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
    }
}

#[tokio::test]
async fn missing_part_of_the_version_is_tolerated() {
    // A newer one would be another matter.
    let samples = [
        apk("1.0", 10, &[ARM64]).edited(|entry| entry["versionCode"] = json!("10")),
        apk("2.0", 20, &[ARM64]).edited(|entry| entry["version"] = json!("")),
        apk("3.0", 19, &[ARM64]).edited(|entry| entry["version"] = json!(3)),
        apk("0.1", 1, &[ARM64]).edited(|entry| {
            entry["version"] = json!(null);
            entry["versionCode"] = json!(null);
        }),
    ];
    let (_server, adapter) = Shop::new(&samples).open().await;
    let query = ResolveQuery::default();
    let listed = adapter.list_versions(&package(), &query).await.unwrap();
    let listed: Vec<_> = listed
        .iter()
        .map(|it| (it.version_name.as_deref(), it.version_code))
        .collect();
    assert_eq!(
        listed,
        [(None, Some(20)), (None, Some(19)), (Some("1.0"), None)]
    );
    // Two versions without a name aren't the same.
    let release = adapter.resolve(&package(), &all(query)).await.unwrap();
    assert_eq!(release.version_name, None);
    assert_eq!(variants(Ok(release)), [(20, vec![ARM64])]);
}

#[tokio::test]
async fn unknown_newest_version_isnt_skipped() {
    let edits: [fn(&mut Value); 3] = [
        |entry| entry["versionCode"] = json!("20"),
        |entry| {
            entry["version"] = json!(null);
            entry["versionCode"] = json!(null);
        },
        |entry| *entry = json!("secret"),
    ];
    for edit in edits {
        let samples = [
            apk("1.0", 10, &[ARM64]),
            apk("2.0", 20, &[ARM64]).edited(edit),
        ];
        for query in [abis(&[]), abis(&[ARM64]), all(sdk(33, abis(&[ARM64])))] {
            let error = Shop::new(&samples).resolve(&query).await.unwrap_err();
            assert!(matches!(error, Error::Parse(_)), "{error:?}");
            assert_harmless(&error);
        }
        // The missing one could be what was asked for.
        let result = Shop::new(&samples).resolve(&code(20, abis(&[]))).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
        // These are there.
        for query in [code(10, abis(&[])), name("1.0", abis(&[]))] {
            let result = Shop::new(&samples).resolve(&query).await;
            assert_eq!(variants(result), [(10, vec![ARM64])]);
        }
    }
}

#[tokio::test]
async fn unknown_newest_version_for_one_of_the_devices_isnt_skipped() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM32]).edited(|entry| entry["versionCode"] = json!(null)),
    ];
    for query in [abis(&[ARM32, ARM64]), abis(&[ARM64, ARM32])] {
        let result = Shop::new(&samples).resolve(&query).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
        let query = code(20, query);
        let result = Shop::new(&samples).resolve(&query).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
}

#[tokio::test]
async fn description_without_a_status_or_a_price_is_an_error() {
    for (field, value) in [
        ("downloadStatus", json!(null)),
        ("distributionDetail", json!(null)),
        ("distributionDetail", json!({})),
    ] {
        let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]).with(field, value);
        let (server, adapter) = shop.open().await;
        let result = adapter.resolve(&package(), &ResolveQuery::default()).await;
        assert!(
            matches!(result, Err(Error::Parse(_))),
            "{field}: {result:?}"
        );
        assert_eq!(count(&server, "/versions"), 0);
    }
}

#[tokio::test]
async fn first_answer_without_files_is_an_error() {
    let answers = [
        json!({"success": 1}),
        json!({"success": 1, "data": null}),
        json!({"success": 1, "data": []}),
        json!({"success": 1, "versions": [apk("1.0", 10, &[ARM64]).describe(0)]}),
    ];
    for answer in answers {
        let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]);
        let shop = shop.answering("/versions?", Reply::new(200, answer.to_string()));
        let (_server, adapter) = shop.open().await;
        for query in [abis(&[]), code(10, abis(&[ARM64]))] {
            let result = adapter.resolve(&package(), &query).await;
            assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
            let result = adapter.list_versions(&package(), &query).await;
            assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
        }
    }
}

#[tokio::test]
async fn renamed_field_isnt_a_missing_version() {
    fn rename(entry: &mut Value, from: &str, to: &str) {
        entry[to] = entry[from].take();
    }
    let without_name = |entry: &mut Value| rename(entry, "version", "versionName");
    let without_code = |entry: &mut Value| rename(entry, "versionCode", "version_code");
    let without_both = |entry: &mut Value| {
        rename(entry, "version", "versionName");
        rename(entry, "versionCode", "version_code");
    };
    let cases: [(fn(&mut Value), _); 4] = [
        (without_name, vec![name("1.0", abis(&[]))]),
        (without_code, vec![code(10, abis(&[]))]),
        (
            without_both,
            vec![code(10, abis(&[])), name("1.0", abis(&[]))],
        ),
        (without_both, vec![abis(&[]), sdk(33, abis(&[ARM64]))]),
    ];
    for (edit, queries) in cases {
        let samples = [apk("1.0", 10, &[ARM64]).edited(edit)];
        let (_server, adapter) = Shop::new(&samples).open().await;
        for query in queries {
            let result = adapter.resolve(&package(), &query).await;
            assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
            let result = adapter.list_versions(&package(), &query).await;
            assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
        }
    }
}

#[tokio::test]
async fn field_that_wasnt_asked_for_may_be_missing() {
    let samples = [
        apk("1.0", 10, &[ARM64]).edited(|entry| entry["version"] = json!(null)),
        apk("2.0", 9, &[ARM64]).edited(|entry| entry["versionCode"] = json!(null)),
    ];
    let result = Shop::new(&samples).resolve(&code(10, abis(&[]))).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    let release = Shop::new(&samples).resolve(&name("2.0", abis(&[]))).await;
    assert_eq!(release.unwrap().variants[0].version_code, None);

    let result = Shop::new(&samples[..1]).resolve(&code(11, abis(&[]))).await;
    assert!(
        matches!(result, Err(Error::VersionNotFound { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn too_long_name_isnt_kept() {
    let samples = [apk("1.0", 10, &[ARM64]), apk("2.0", 9, &[ARM64])];
    let [first, second] = samples;
    let samples = [
        first.edited(|entry| entry["version"] = json!("a".repeat(1000))),
        second.edited(|entry| entry["version"] = json!("a".repeat(1001))),
    ];
    let (_server, adapter) = Shop::new(&samples).open().await;
    let query = ResolveQuery::default();
    let listed = adapter.list_versions(&package(), &query).await.unwrap();
    let lengths = listed
        .iter()
        .map(|it| it.version_name.as_ref().map(String::len));
    assert_eq!(lengths.collect::<Vec<_>>(), [Some(1000), None]);
}

#[tokio::test]
async fn repeated_abi_is_kept_once() {
    let abis = |entry: &mut Value| entry["abis"] = json!(["arm64-v8a", "x86", "arm64-v8a", 1]);
    let samples = [apk("1.0", 10, &[ARM64]).edited(abis)];
    let result = Shop::new(&samples).resolve(&ResolveQuery::default()).await;
    assert_eq!(variants(result), [(10, vec![ARM64, Abi::X86])]);
}

/// Answers with lists of the same `count` files for each device.
fn long_lists(count: usize, page: usize) -> Shop {
    let entries = vec![json!({"version": "1.0", "versionCode": 10}); page];
    let entries = success(&json!(entries));
    Shop::new(&[]).intercept(move |target, _| {
        let (_, offset) = target.split_once("offset%5D=")?;
        let offset: usize = offset.split('&').next().unwrap().parse().unwrap();
        Some(if offset < count {
            entries.clone()
        } else {
            success(&json!([]))
        })
    })
}

#[tokio::test]
async fn answer_has_no_more_files_than_requested() {
    let query = sdk(33, abis(&[ARM64]));
    for (page, is_ok) in [(500, true), (501, false)] {
        let (_server, adapter) = long_lists(page, page).open().await;
        let result = adapter.list_versions(&package(), &query).await;
        assert_eq!(result.is_ok(), is_ok, "{result:?}");
        if let Err(error) = result {
            assert!(matches!(error, Error::Parse(_)), "{error:?}");
        }
    }
}

#[tokio::test]
async fn files_of_every_device_are_limited() {
    for (count, is_ok) in [(5000, true), (5500, false)] {
        let (_server, adapter) = long_lists(count, 500).open().await;
        let query = sdk(33, abis(&[]));
        let result = adapter.list_versions(&package(), &query).await;
        assert_eq!(result.is_ok(), is_ok, "{count}: {result:?}");
        if let Err(error) = result {
            assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
        }
    }
    // Four devices, and then two for the reason
    let missing = all(sdk(33, code(11, abis(&[]))));
    let result = long_lists(5000, 500).resolve(&missing).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn length_of_an_answer_is_limited() {
    let query = sdk(33, abis(&[ARM64]));
    for (len, is_ok) in [(1 << 20, true), ((1 << 20) + 1, false)] {
        let mut answer = json!({
            "success": 1,
            "data": [apk("1.0", 10, &[ARM64]).describe(0)],
            "more": "",
        });
        let rest = len - answer.to_string().len();
        answer["more"] = json!("a".repeat(rest));
        let answer = Reply::new(200, answer.to_string());
        let shop = Shop::new(&[])
            .intercept(move |target, _| target.contains("offset%5D=0&").then(|| answer.clone()));
        let shop = Shop {
            samples: vec![apk("1.0", 10, &[ARM64])],
            ..shop
        };
        let result = shop.resolve(&query).await;
        assert_eq!(result.is_ok(), is_ok, "{result:?}");
        if let Err(error) = result {
            assert!(matches!(error, Error::Http { .. }), "{error:?}");
        }
    }
}

#[tokio::test]
async fn unencrypted_url_is_changed_or_refused() {
    let resolve = async |url: &str| {
        let answer = success(&json!({"downloadURL": url, "sha256": sha256(0)}));
        let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]).answering("downloadUrl", answer);
        shop.resolve(&ResolveQuery::default()).await
    };
    let release = resolve("http://dw.example.org/secret").await.unwrap();
    let url = &release.variants[0].artifacts[0].url;
    assert_eq!(url.expose().as_str(), "https://dw.example.org/secret");
    let error = resolve("http://dw.example.org:8080/secret").await;
    let error = error.unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert_harmless(&error);
}

#[tokio::test]
async fn entry_that_isnt_an_object_is_left_out() {
    let entries = json!([apk("1.0", 10, &[ARM64]).describe(0), null, "secret", 1, []]);
    let shop = Shop::new(&[]).intercept(move |target, _| {
        let is_first = target.contains("offset%5D=0&");
        // The next answer starts after everything in this one.
        let is_second = target.contains("offset%5D=5&");
        match target.contains("/versions?") {
            true if is_first => Some(success(&entries)),
            true if is_second => Some(success(&json!([]))),
            true => Some(failure(400, -51)),
            false => None,
        }
    });
    let result = shop.resolve(&code(10, all(abis(&[])))).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}

#[tokio::test]
async fn answer_about_something_else_is_an_error() {
    let shops = [
        Shop::new(&[apk("1.0", 10, &[ARM64])]).with("appID", json!(APP + 1)),
        Shop::new(&[apk("1.0", 10, &[ARM64])]).with("packagename", json!("org.example.secret")),
        Shop::new(&[apk("1.0", 10, &[ARM64])]).answering(
            "downloadUrl",
            success(&json!({"downloadURL": file_url(0), "sha256": sha256(1)})),
        ),
    ];
    for shop in shops {
        let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert_harmless(&error);
    }
}

#[tokio::test]
async fn url_is_checked() {
    let answers = [
        json!({"sha256": sha256(0)}),
        json!({"downloadURL": null, "sha256": sha256(0)}),
        json!({"downloadURL": ["https://example.org/secret"], "sha256": sha256(0)}),
        json!({"downloadURL": "secret", "sha256": sha256(0)}),
        json!({"downloadURL": "file:///secret", "sha256": sha256(0)}),
        json!({"downloadURL": file_url(0)}),
        json!({"downloadURL": file_url(0), "sha256": null}),
        json!({"downloadURL": file_url(0), "sha256": "secret"}),
        json!(null),
        json!("secret"),
    ];
    for answer in answers {
        let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]);
        let shop = shop.answering("downloadUrl", success(&answer));
        let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{answer}: {error:?}");
        assert_harmless(&error);
    }
}

/// Parts of the targets of every request that needs the token.
const REQUESTS: [&str; 5] = [
    "byPackagename",
    "/device/0",
    "/tracker/",
    "/versions?",
    "downloadUrl",
];

#[tokio::test]
async fn unreadable_answer_is_an_error() {
    let answers = [
        Reply::new(200, "<html>secret</html>"),
        Reply::new(200, ""),
        Reply::new(200, "[]"),
        Reply::new(200, r#"{"success": "secret"}"#),
        Reply::new(200, r#"{"data": "secret"}"#),
        Reply::new(200, r#"{"success": 1, "data": {"appID": 1"#),
    ];
    for part in REQUESTS {
        for answer in &answers {
            let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]).answering(part, answer.clone());
            let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
            assert!(matches!(error, Error::Parse(_)), "{part}: {error:?}");
            assert_harmless(&error);
        }
    }
}

#[tokio::test]
async fn data_of_another_kind_is_an_error() {
    // A device has no data that is needed.
    for part in ["byPackagename", "/device/0", "/versions?", "downloadUrl"] {
        for data in [json!("secret"), json!(17), json!({"secret": 1})] {
            let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]).answering(part, success(&data));
            let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
            assert!(matches!(error, Error::Parse(_)), "{part} {data}: {error:?}");
            assert_harmless(&error);
        }
    }
}

#[tokio::test]
async fn refusal_isnt_a_missing_package() {
    // Those that mean something else elsewhere are among them.
    let codes = [-51, -56, -86, -118, -28, -1];
    for part in REQUESTS {
        for (status, code) in [404, 400, 200]
            .into_iter()
            .flat_map(|status| codes.map(|code| (status, code)))
        {
            let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]);
            let shop = shop.answering(part, failure(status, code));
            let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
            let Error::Http {
                status: Some(found),
                message,
                ..
            } = &error
            else {
                panic!("{part}: {error:?}");
            };
            assert_eq!(*found, status);
            assert!(message.contains(&code.to_string()), "{message}");
            assert_harmless(&error);
        }
    }
}

#[tokio::test]
async fn refusal_without_a_reason_is_an_error() {
    for part in REQUESTS {
        for status in [400, 404, 403, 410] {
            let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]);
            let shop = shop.answering(part, Reply::new(status, "<html>secret</html>"));
            let error = shop.resolve(&ResolveQuery::default()).await.unwrap_err();
            assert!(
                matches!(error, Error::Http { status: Some(found), .. } if found == status),
                "{part}: {error:?}"
            );
            assert_harmless(&error);
        }
    }
}

#[tokio::test]
async fn meaning_of_a_number_depends_on_the_request() {
    // Only the lookup knows whether the store has the package.
    for (part, code) in [
        ("/device/0", -29),
        ("/versions?", -29),
        ("downloadUrl", -29),
        ("byPackagename", -84),
        ("downloadUrl", -75),
    ] {
        let shop = Shop::new(&[apk("1.0", 10, &[ARM64])]);
        let result = shop
            .answering(part, failure(404, code))
            .resolve(&ResolveQuery::default())
            .await;
        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    }
}

#[tokio::test]
async fn failure_of_the_store_isnt_a_broken_build() {
    let samples = [apk("1.0", 10, &[ARM64]), apk("1.0", 11, &[ARM64])];
    let shop = Shop::new(&samples).answering("/file/1000/", failure(404, -56));
    let result = shop.resolve(&all(ResolveQuery::default())).await;
    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
}

#[tokio::test]
async fn package_id_is_part_of_the_path() {
    let (server, adapter) = Shop::new(&[apk("1.0", 10, &[ARM64])]).open().await;
    let result = adapter.resolve(&package(), &ResolveQuery::default()).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    let target = format!("GET /eapi/apps/byPackagename/{PACKAGE}?lang=en");
    assert_eq!(count(&server, &target), 1);
}
