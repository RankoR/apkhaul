//! The signature that the Chinese store demands for a download. The other one doesn't check it, so it
//! gets none.
//!
//! On 2026-12-25, the store accepted such a signature, and refused a wrong one and a request without any.
//! The description comes from four open-source clients, which agree with each other and say that the
//! store's own app signs its requests like this:
//! [xiaomi-apk-download](https://github.com/6Kmfi6HP/xiaomi-apk-download) (no license),
//! [AppMarket](https://github.com/HSSkyBoy/AppMarket) (Apache-2.0),
//! [qqDecoder](https://github.com/CattaFish/qqDecoder) (no license), and
//! [onekey-updater](https://github.com/MCheng404/onekey-updater) (GPL-3.0). None of their code is
//! used here.
//!
//! Three parameters are added: a nonce `_n`, the signature `_s`, and its version `_v`. The nonce is the
//! time in milliseconds and a random number, and the time modulo 4 selects the hash function. The
//! signed text is the path, a line feed, and the parameters in alphabetical order, each as the name,
//! `&`, and the value backwards, with `=` between them.
//!
//! The store accepted the same nonce twice, and one that was an hour old. So a request that failed can be
//! sent again as it is, and the clock doesn't have to be right.
//!
//! The store knows more parameters than those that it verifies. All that this adapter sends are among
//! the latter.

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::hmac;
use base64::Engine;
use base64::alphabet::Alphabet;
use base64::engine::general_purpose::{GeneralPurpose, NO_PAD};
use url::Url;

/// First part of the key, which the nonce completes. It is known from the clients above, which all have
/// the same one, so it is public and no secret of a user.
const PUBLIC_KEY: &str = "good luck!";

const BASE64: GeneralPurpose = GeneralPurpose::new(&ALPHABET, NO_PAD);
const ALPHABET: Alphabet =
    match Alphabet::new("leDTKhmg4MafVFp73x6djvLiHn2G9XPruARBwS0q1OzNJt8WobZsQcYyEICk5U-_") {
        Ok(alphabet) => alphabet,
        // The compiler evaluates this, so it can't happen at run time.
        Err(_) => panic!("not an alphabet"),
    };

/// Makes a signature unique.
pub(super) struct Nonce(String);

impl Nonce {
    pub(super) fn new() -> Self {
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        Self::at(time.unwrap_or_default().as_millis(), fastrand::u16(..1000))
    }

    /// Changes the time by up to three milliseconds, so that it stands for SHA-256.
    pub(super) fn at(millis: u128, random: u16) -> Self {
        Self(format!("{}_{random}", millis / 4 * 4 + 1))
    }
}

/// Signs the URL of a request. It must not have a parameter that the store doesn't verify.
pub(super) fn sign(url: &mut Url, nonce: &Nonce) {
    let mut parameters: Vec<_> = url.query_pairs().into_owned().collect();
    parameters.push(("_n".into(), nonce.0.clone()));
    parameters.sort_by_cached_key(|(name, value)| format!("{name}={value}").to_lowercase());
    let parameters: Vec<_> = parameters
        .into_iter()
        .map(|(name, value)| format!("{name}&{}", value.chars().rev().collect::<String>()))
        .collect();
    let text = format!("{}\n{}", url.path(), parameters.join("="));

    let key = format!("{PUBLIC_KEY}{}", nonce.0);
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    let signature = BASE64.encode(hmac::sign(&key, text.as_bytes()));
    url.query_pairs_mut()
        .append_pair("_n", &nonce.0)
        .append_pair("_s", &signature)
        .append_pair("_v", "1");
}
