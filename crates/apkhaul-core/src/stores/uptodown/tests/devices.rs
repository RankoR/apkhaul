//! Which devices are registered, and when.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use aws_lc_rs::hmac;
use serde_json::{Value, json};
use url::form_urlencoded;

use super::{
    ARM32, ARM64, Shop, X64, abis, all, apk, at_first, code, count, failure, name, package, sdk,
    success, variants,
};
use crate::Error;
use crate::model::{Abi, ResolveQuery};
use crate::store::Store;
use crate::stores::uptodown::device::Device;
use crate::tests::server::{Reply, Request, Server};

pub(super) const REGISTRATION: &str = "/tracker/";

pub(super) fn shop() -> Shop {
    Shop::new(&[apk("1.0", 10, &[ARM64]), apk("1.0", 11, &[ARM32])])
}

/// A query that needs one device.
pub(super) fn query() -> ResolveQuery {
    sdk(33, abis(&[ARM64]))
}

/// Every device that was registered, in this order.
pub(super) fn registered(server: &Server) -> Vec<Value> {
    let requests = server.requests();
    let requests = requests.iter().filter(|it| it.line.contains(REGISTRATION));
    requests.map(device).collect()
}

fn device(request: &Request) -> Value {
    let form = form_urlencoded::parse(&request.body);
    let (_, device) = form.into_iter().find(|(name, _)| name == "device").unwrap();
    serde_json::from_str(&device).unwrap()
}

#[test]
fn identifier_depends_only_on_the_kind_of_device_and_the_secret() {
    let old = vec![Abi::X86, Abi::Mips, Abi::Mips64];
    // Computed with the `hmac` module of Python.
    for (secret, sdk, abis, expected) in [
        ("0123456789abcdef", 33, vec![ARM64], "035dee89d279b8e5"),
        ("0123456789abcdef", 99, vec![ARM64], "d2630cdd63173444"),
        ("0123456789abcdef", 33, old, "fb6cda776aec4889"),
        ("ffffffffffffffff", 33, vec![ARM64], "0887878a49682ab6"),
    ] {
        let secret = hmac::Key::new(hmac::HMAC_SHA256, secret.repeat(4).as_bytes());
        assert_eq!(Device { sdk, abis }.identifier(&secret), expected);
    }
}

#[test]
fn device_has_its_abis_by_size() {
    let device = Device {
        sdk: 33,
        abis: vec![ARM64, X64, ARM32, Abi::Riscv64, Abi::Mips64, Abi::X86],
    };
    let description = device.describe("0123");
    assert_eq!(description["identifier"], "0123");
    assert_eq!(
        description["supported64BitsABIs"],
        json!(["arm64-v8a", "x86_64", "riscv64", "mips64"])
    );
    assert_eq!(
        description["supported32BitsABIs"],
        json!(["armeabi-v7a", "x86"])
    );
}

#[tokio::test]
async fn device_is_only_as_precise_as_the_query() {
    let (server, adapter) = shop().open().await;
    let query = sdk(30, abis(&[ARM64, ARM32]));
    adapter.resolve(&package(), &query).await.unwrap();

    let devices = registered(&server);
    let described: Vec<_> = devices
        .iter()
        .map(|it| (it["sdk"].clone(), it["supportedABIs"].clone()))
        .collect();
    let expected = ["arm64-v8a", "armeabi-v7a"].map(|abi| (json!(30), json!([abi])));
    assert_eq!(described, expected);
    for device in &devices {
        for field in ["brand", "model", "manufacturer"] {
            assert_eq!(device[field], "generic");
        }
        assert_eq!(device["userID"], json!(null));
    }
}

#[tokio::test]
async fn known_device_isnt_registered() {
    let (server, adapter) = shop().open().await;
    for _ in 0..3 {
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
        assert_eq!(count(&server, REGISTRATION), 1);
    }
}

#[tokio::test]
async fn query_needs_few_devices() {
    let both = [ARM64, ARM32];
    let missing = code(77, abis(&[]));
    let cases = [
        // The newest version could be for any of the ABIs and API levels.
        (abis(&[]), 2, 8),
        (sdk(33, abis(&[])), 1, 4),
        (abis(&[ARM64]), 2, 2),
        (sdk(33, abis(&[ARM64])), 1, 1),
        (abis(&both), 4, 4),
        (sdk(33, abis(&both)), 2, 2),
        (sdk(33, abis(&[ARM64, ARM64])), 1, 1),
        // A certain code can't get better.
        (code(10, abis(&[])), 1, 8),
        (code(10, abis(&both)), 1, 4),
        (code(11, abis(&both)), 3, 4),
        (code(10, sdk(33, abis(&both))), 1, 2),
        // But the ABI can have another build of the version for new API levels.
        (name("1.0", abis(&both)), 2, 4),
        (name("1.0", abis(&[X64, ARM32, ARM64])), 4, 6),
        (name("1.0", sdk(33, abis(&both))), 1, 2),
        (missing.clone(), 2, 8),
    ];
    // One device with every ABI shows for each API level why nothing was found. A list has no place for
    // that.
    let without_a_result = [
        (code(10, abis(&[X64])), 3, 3, 2),
        (code(10, sdk(30, abis(&[X64]))), 4, 4, 1),
        (sdk(20, abis(&[])), 2, 5, 4),
        (sdk(20, abis(&[ARM64])), 2, 2, 1),
        (sdk(33, missing), 2, 5, 4),
        (code(77, abis(&both)), 6, 6, 4),
        (code(77, sdk(30, abis(&both))), 8, 8, 2),
    ];
    let cases = cases.map(|(query, resolve, all)| (query, resolve, all, all));
    for (query, resolve, every, list) in cases.into_iter().chain(without_a_result) {
        let (server, adapter) = shop().open().await;
        let _ = adapter.resolve(&package(), &query).await;
        let devices = registered(&server);
        assert_eq!(devices.len(), resolve, "{query:?}");
        let ids: HashSet<_> = devices.iter().map(|it| &it["identifier"]).collect();
        assert_eq!(ids.len(), resolve, "{query:?}");

        for (is_list, expected) in [(true, list), (false, every)] {
            let (server, adapter) = shop().open().await;
            if is_list {
                adapter.list_versions(&package(), &query).await.unwrap();
            } else {
                let _ = adapter.resolve(&package(), &all(query.clone())).await;
            }
            assert_eq!(count(&server, REGISTRATION), expected, "{query:?}");
            // Each device is asked for once more than it needs to be registered.
            let lists = count(&server, "offset%5D=0&");
            assert_eq!(lists, 2 * expected, "{query:?}");
        }
    }
}

#[tokio::test]
async fn best_build_is_found_with_few_devices() {
    let samples = [
        apk("1.0", 10, &[ARM32]),
        apk("1.0", 11, &[ARM64]),
        apk("1.0", 12, &[ARM64]).needs(35),
        apk("1.0", 13, &[ARM32]),
        apk("2.0", 20, &[ARM32]),
    ];
    for (query, expected) in [
        (name("1.0", abis(&[ARM64, ARM32])), (12, vec![ARM64])),
        (name("1.0", abis(&[ARM32, ARM64])), (13, vec![ARM32])),
        (code(12, abis(&[ARM32, ARM64])), (12, vec![ARM64])),
        (abis(&[ARM64, ARM32]), (20, vec![ARM32])),
    ] {
        let result = Shop::new(&samples).resolve(&query).await;
        assert_eq!(variants(result), [expected], "{query:?}");
    }
}

#[tokio::test]
async fn forgotten_device_is_registered_again() {
    let forgets = Arc::new(AtomicBool::new(false));
    let shop = shop().intercept({
        let forgets = Arc::clone(&forgets);
        move |target, _| {
            let is_forgotten =
                target.contains("/versions?") && forgets.swap(false, Ordering::SeqCst);
            is_forgotten.then(|| failure(404, -75))
        }
    });
    let (server, adapter) = shop.open().await;
    // A failure that has passed isn't counted.
    for registrations in 1..=5 {
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])]);
        assert_eq!(count(&server, REGISTRATION), registrations);
        forgets.store(true, Ordering::SeqCst);
    }
    let devices = registered(&server);
    assert!(devices.iter().all(|it| *it == devices[0]));
}

#[tokio::test]
async fn list_that_learns_late_of_a_device_is_requested_again() {
    // The client of the tests repeats something three times.
    for (times, is_ok) in [(2, true), (4, true), (5, false)] {
        let shop = shop().intercept(at_first("/versions?", times, failure(404, -75)));
        let (server, adapter) = shop.open().await;
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(result.is_ok(), is_ok, "{times}: {result:?}");
        assert_eq!(count(&server, "/versions?"), 5.min(times + 1));
        assert_eq!(count(&server, REGISTRATION), 1);
    }
}

#[tokio::test]
async fn store_without_a_memory_gets_no_more_registrations() {
    let knows = Arc::new(AtomicBool::new(false));
    let shop = shop().intercept({
        let knows = Arc::clone(&knows);
        move |target, _| {
            let is_forgotten = target.contains("/versions?") && !knows.load(Ordering::SeqCst);
            is_forgotten.then(|| failure(404, -75))
        }
    });
    let (server, adapter) = shop.open().await;
    let mut messages = HashSet::new();
    for (registrations, lists) in [(1, 5), (2, 10), (2, 11), (2, 12)] {
        let error = adapter.resolve(&package(), &query()).await.unwrap_err();
        let status = Some(404);
        assert!(
            matches!(error, Error::Http { status: found, .. } if found == status),
            "{error:?}"
        );
        messages.insert(error.to_string());
        assert_eq!(count(&server, REGISTRATION), registrations);
        assert_eq!(count(&server, "/versions?"), lists);
    }
    assert_eq!(messages.len(), 1, "{messages:?}");

    // The store is still asked, so it can come to its senses.
    knows.store(true, Ordering::SeqCst);
    let result = adapter.resolve(&package(), &query()).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    knows.store(false, Ordering::SeqCst);
    adapter.resolve(&package(), &query()).await.unwrap_err();
    assert_eq!(count(&server, REGISTRATION), 3);
}

#[tokio::test]
async fn parallel_queries_dont_add_to_the_registrations() {
    let shop = shop().answering("/versions?", failure(404, -75));
    let (server, adapter) = shop.open().await;
    let (package, query) = (package(), query());
    let results = tokio::join!(
        adapter.resolve(&package, &query),
        adapter.resolve(&package, &query),
        adapter.resolve(&package, &query),
    );
    assert!(results.0.is_err() && results.1.is_err() && results.2.is_err());
    let registrations = count(&server, REGISTRATION);
    assert!((1..=2).contains(&registrations), "{registrations}");
}

#[tokio::test]
async fn long_list_doesnt_add_to_the_registrations() {
    // The store doesn't know the device for a moment after each answer.
    let lists = AtomicUsize::new(0);
    let shop = Shop {
        page: 1,
        ..Shop::new(&[1, 2, 3, 4, 5].map(|code| apk("1.0", code, &[ARM64])))
    };
    let shop = shop.intercept(move |target, _| {
        let is_list = target.contains("/versions?");
        let is_forgotten = is_list && lists.fetch_add(1, Ordering::SeqCst) % 2 == 0;
        is_forgotten.then(|| failure(404, -75))
    });
    let (server, adapter) = shop.open().await;
    let result = adapter.list_versions(&package(), &query()).await;
    assert_eq!(result.unwrap().len(), 5);
    assert_eq!(count(&server, REGISTRATION), 1);
}

#[tokio::test]
async fn refused_device_isnt_registered_again() {
    let shop = shop().answering(REGISTRATION, failure(400, -28));
    let (server, adapter) = shop.open().await;
    for _ in 0..3 {
        let result = adapter.resolve(&package(), &query()).await;
        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
        assert_eq!(count(&server, REGISTRATION), 1);
    }
    // Nothing is known about another one.
    let other = sdk(30, abis(&[ARM64]));
    assert!(adapter.resolve(&package(), &other).await.is_err());
    assert_eq!(count(&server, REGISTRATION), 2);
}

#[tokio::test]
async fn unreadable_answer_to_a_registration_isnt_a_refusal() {
    let page = || Reply::new(200, "<html>");
    let shop = shop().intercept(at_first(REGISTRATION, 1, page()));
    let (_server, adapter) = shop.open().await;
    let result = adapter.resolve(&package(), &query()).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    let result = adapter.resolve(&package(), &query()).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);

    let shop = Shop::new(&[]).answering(REGISTRATION, page());
    let (server, adapter) = shop.open().await;
    for registrations in [1, 2, 2] {
        assert!(adapter.resolve(&package(), &query()).await.is_err());
        assert_eq!(count(&server, REGISTRATION), registrations);
    }
}

#[tokio::test]
async fn failure_of_the_network_isnt_remembered() {
    // Four attempts for each query
    let shop = shop().intercept(at_first(REGISTRATION, 12, Reply::new(503, "")));
    let (_server, adapter) = shop.open().await;
    for _ in 0..3 {
        let result = adapter.resolve(&package(), &query()).await;
        assert!(
            matches!(
                result,
                Err(Error::Http {
                    status: Some(503),
                    ..
                })
            ),
            "{result:?}"
        );
    }
    let result = adapter.resolve(&package(), &query()).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}

#[tokio::test]
async fn slow_registration_delays_only_queries_for_the_same_device() {
    let shop = shop().intercept(|target, request| {
        let is_slow = target.contains(REGISTRATION) && device(request)["sdk"] == 33;
        is_slow.then(|| failure(400, -28).after(Duration::from_secs(60)))
    });
    let (server, adapter) = shop.open().await;
    let package = package();
    let (slow, fast) = (query(), sdk(30, abis(&[ARM64])));
    let after_the_start = async {
        while count(&server, REGISTRATION) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        adapter.resolve(&package, &fast).await
    };
    let result = tokio::select! {
        _ = adapter.resolve(&package, &slow) => panic!("the slow one was faster"),
        result = after_the_start => result,
        () = tokio::time::sleep(Duration::from_secs(20)) => panic!("both wait"),
    };
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}

#[tokio::test]
async fn answer_to_a_registration_needs_no_data() {
    let accepted = success(&json!(null));
    let shop = shop().intercept(at_first(REGISTRATION, 1, accepted));
    let (_server, adapter) = shop.open().await;
    // The mock doesn't know this one, so it takes a second registration.
    let result = adapter.resolve(&package(), &query()).await;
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
    let result = adapter.resolve(&package(), &query()).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}
