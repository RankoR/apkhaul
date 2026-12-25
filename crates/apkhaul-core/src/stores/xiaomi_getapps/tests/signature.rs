use url::Url;

use crate::stores::xiaomi_getapps::signature::{Nonce, sign};

fn signed(url: &str, nonce: &Nonce) -> String {
    let mut url = Url::parse(url).unwrap();
    sign(&mut url, nonce);
    url.into()
}

/// The expected signatures come from another implementation, whose requests the store accepted.
#[test]
fn signature_is_the_one_that_the_store_accepts() {
    let china = "https://app.market.xiaomi.com/apm/download/1122?lo=CN&la=zh&os=OS2.0&sdk=1000\
                 &cpuArchitecture=arm64-v8a&marketVersion=40007460&packageName=org.example.app\
                 &targetVersionCode=42";
    assert_eq!(
        signed(china, &Nonce::at(1_798_230_000_001, 7)),
        format!("{china}&_n=1798230000001_7&_s=aJtSolTof-NzeZBNNIszjBuFuMbvpTwalGVOJh4LajK&_v=1")
    );

    let latest = "https://app.market.xiaomi.com/apm/download/77654?lo=CN&la=en&os=OS2.0&sdk=19\
                  &cpuArchitecture=x86_64&marketVersion=40007460&packageName=org.example.other";
    assert_eq!(
        signed(latest, &Nonce::at(1_798_230_000_005, 999)),
        format!(
            "{latest}&_n=1798230000005_999&_s=bab0V7mR3m_oZFa7-Qab4FUuSWGN7LLwQ6OLrTi7wxH&_v=1"
        )
    );
}

#[test]
fn time_in_the_nonce_always_stands_for_sha256() {
    let url = "https://store.example/1?lo=CN";
    for millis in 8..12 {
        let expected = signed(url, &Nonce::at(9, 0));
        assert_eq!(signed(url, &Nonce::at(millis, 0)), expected);
    }
    assert_ne!(
        signed(url, &Nonce::at(12, 0)),
        signed(url, &Nonce::at(9, 0))
    );
}

#[test]
fn nonce_has_the_current_time() {
    let time = || {
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        time.unwrap().as_millis()
    };
    let before = time();
    let url: Url = signed("https://store.example/1", &Nonce::new())
        .parse()
        .unwrap();
    let after = time();

    let (_, nonce) = url.query_pairs().find(|(name, _)| name == "_n").unwrap();
    let (millis, random) = nonce.split_once('_').unwrap();
    let millis: u128 = millis.parse().unwrap();
    assert!((before - 3..=after + 1).contains(&millis));
    assert!(random.parse::<u16>().unwrap() < 1000);
}
