use serde_json::json;

use super::{
    ARM32, ARM64, Sample, Shop, X64, abis, apk, code, count, name, package, sdk, variants,
};
use crate::model::{Abi, ResolveQuery, TrustLevel};
use crate::store::Store;
use crate::{Error, Result};

/// Name, code, and ABIs of the versions.
type Listed = Vec<(Option<String>, Option<i64>, Vec<Abi>)>;

async fn list(shop: Shop, query: &ResolveQuery) -> Result<Listed> {
    let (_server, adapter) = shop.open().await;
    let versions = adapter.list_versions(&package(), query).await?;
    for version in &versions {
        assert_eq!(version.trust_level, TrustLevel::ThirdPartyUntrusted);
    }
    let versions = versions.into_iter();
    Ok(versions
        .map(|it| (it.version_name, it.version_code, it.abis))
        .collect())
}

fn version(name: &str, code: i64, abis: &[Abi]) -> (Option<String>, Option<i64>, Vec<Abi>) {
    (Some(name.into()), Some(code), abis.to_vec())
}

fn samples() -> [Sample; 6] {
    [
        apk("1.0", 10, &[ARM64, ARM32]).targets(22),
        apk("2.0", 20, &[ARM64]),
        apk("2.0", 20, &[ARM32]),
        apk("2.0", 21, &[X64]),
        apk("2.1", 30, &[Abi::Universal]),
        apk("3.0", 40, &[ARM64]).needs(35),
    ]
}

#[tokio::test]
async fn every_version_is_listed_once() {
    let shop = Shop::new(&samples());
    let listed = list(shop, &ResolveQuery::default()).await.unwrap();
    let expected = [
        version("3.0", 40, &[ARM64]),
        version("2.1", 30, &[Abi::Universal]),
        version("2.0", 21, &[X64]),
        version("2.0", 20, &[ARM64, ARM32]),
        version("1.0", 10, &[ARM64, ARM32]),
    ];
    assert_eq!(listed, expected);
}

#[tokio::test]
async fn every_abi_is_listed() {
    let known = [
        ARM64,
        ARM32,
        Abi::Armeabi,
        Abi::X86,
        X64,
        Abi::Mips,
        Abi::Mips64,
        Abi::Riscv64,
        Abi::Universal,
    ];
    let samples = known.map(|abi| apk("1.0", 10 + abi as i64, &[abi]));
    let listed = list(Shop::new(&samples), &ResolveQuery::default()).await;
    let mut found: Vec<_> = listed.unwrap().into_iter().flat_map(|it| it.2).collect();
    found.sort();
    assert_eq!(found, known);
}

#[tokio::test]
async fn query_restricts_the_list() {
    let codes = async |query: ResolveQuery| -> Vec<i64> {
        let listed = list(Shop::new(&samples()), &query).await.unwrap();
        listed
            .into_iter()
            .map(|(_, code, _)| code.unwrap())
            .collect()
    };
    assert_eq!(codes(name("2.0", abis(&[]))).await, [21, 20]);
    assert_eq!(codes(code(10, abis(&[]))).await, [10]);
    assert_eq!(codes(abis(&[X64])).await, [30, 21]);
    assert_eq!(codes(abis(&[ARM32, X64])).await, [30, 21, 20, 10]);
    assert_eq!(codes(sdk(34, abis(&[]))).await, [30, 21, 20]);
    assert_eq!(codes(sdk(33, abis(&[]))).await, [30, 21, 20, 10]);
    // The store has the package.
    assert!(codes(name("4.0", abis(&[]))).await.is_empty());
    assert!(codes(code(21, abis(&[ARM64]))).await.is_empty());
    assert!(codes(sdk(20, abis(&[]))).await.is_empty());
}

#[tokio::test]
async fn long_list_is_read_to_the_end() {
    let samples: Vec<_> = (1..=25).map(|code| apk("1.0", code, &[ARM64])).collect();
    let shop = Shop {
        page: 10,
        ..Shop::new(&samples)
    };
    let (server, adapter) = shop.open().await;
    let query = sdk(33, abis(&[ARM64]));
    let listed = adapter.list_versions(&package(), &query).await.unwrap();
    let codes: Vec<_> = listed.iter().map(|it| it.version_code.unwrap()).collect();
    assert_eq!(codes, (1..=25).rev().collect::<Vec<_>>());
    // The store decides how many there are in an answer. At first, it doesn't know the device.
    for (offset, requests) in [(0, 2), (10, 1), (20, 1), (25, 1), (30, 0)] {
        let part = format!("page%5Boffset%5D={offset}&");
        assert_eq!(count(&server, &part), requests, "{offset}");
    }
}

#[tokio::test]
async fn list_that_is_too_long_is_an_error() {
    let samples: Vec<_> = (1..=20).map(|code| apk("1.0", code, &[ARM64])).collect();
    let shop = |samples: &[Sample]| Shop {
        page: 1,
        ..Shop::new(samples)
    };
    // One answer is needed for the end.
    let query = sdk(33, abis(&[ARM64]));
    let listed = list(shop(&samples[..19]), &query).await;
    assert_eq!(listed.unwrap().len(), 19);
    let listed = list(shop(&samples), &query).await;
    assert!(matches!(listed, Err(Error::Unsupported(_))), "{listed:?}");

    let resolve = async |wanted| shop(&samples).resolve(&code(wanted, query.clone())).await;
    assert!(resolve(1).await.is_ok());
    // It could be in the rest.
    let result = resolve(0).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn unknown_abis_make_the_list_empty() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("1.0", 10, &[ARM32]).edited(|entry| entry["abis"] = json!([])),
    ];
    let listed = list(Shop::new(&samples), &ResolveQuery::default()).await;
    assert_eq!(listed.unwrap(), [version("1.0", 10, &[])]);
    // The store says that it is for this ABI.
    let listed = list(Shop::new(&samples), &abis(&[ARM32])).await;
    assert_eq!(listed.unwrap(), [version("1.0", 10, &[])]);
}

#[tokio::test]
async fn versions_are_listed_even_if_they_arent_offered() {
    let shop = Shop::new(&samples()).with("downloadStatus", json!("ExternalDownload"));
    let listed = list(shop, &ResolveQuery::default()).await;
    assert_eq!(listed.unwrap().len(), 5);
}

#[tokio::test]
async fn abi_is_also_checked_here() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]).edited(|entry| entry["abis"] = json!(["x86"])),
    ];
    let query = abis(&[ARM64]);
    let listed = list(Shop::new(&samples), &query).await;
    assert_eq!(listed.unwrap(), [version("1.0", 10, &[ARM64])]);
    let result = Shop::new(&samples).resolve(&query).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    let result = Shop::new(&samples[1..]).resolve(&query).await;
    assert!(
        matches!(result, Err(Error::ArchNotAvailable { .. })),
        "{result:?}"
    );
}
