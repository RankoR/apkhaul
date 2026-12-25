//! The made-up devices that the store lists files for.

use aws_lc_rs::hmac;
use serde_json::{Value, json};

use super::session::{CLIENT, hex};
use crate::model::Abi;

/// A made-up device. The store lists only files that it can install.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Device {
    pub(super) sdk: u32,
    pub(super) abis: Vec<Abi>,
}

impl Device {
    /// Always the same for this kind of device and this secret, so that it isn't registered again as long
    /// as the store remembers it. It has the form of an Android ID.
    pub(super) fn identifier(&self, secret: &hmac::Key) -> String {
        let abis: Vec<_> = self.abis.iter().map(|abi| abi.as_str()).collect();
        let kind = format!("{} {}", self.sdk, abis.join(","));
        let tag = hmac::sign(secret, kind.as_bytes());
        hex(tag.as_ref()).chars().take(16).collect()
    }

    /// Apart from the API level and the ABIs, nothing here has an effect on the lists, but the store
    /// wants to have it.
    pub(super) fn describe(&self, identifier: &str) -> Value {
        let is_64_bit = |abi: &Abi| {
            matches!(
                abi,
                Abi::Arm64V8a | Abi::X86_64 | Abi::Mips64 | Abi::Riscv64
            )
        };
        let (abis_64, abis_32): (Vec<Abi>, Vec<Abi>) =
            self.abis.iter().partition(|it| is_64_bit(it));
        json!({
            "identifier": identifier,
            "userID": null,
            "country": "US",
            "language": "en",
            "brand": "generic",
            "model": "generic",
            "manufacturer": "generic",
            "sdk": self.sdk,
            "displayWidth": 1080,
            "displayHeight": 1920,
            "displayDensity": 3.0,
            "density": "xxhdpi",
            "ram": 8_u64 << 30,
            "operador": "",
            "supportedABIs": self.abis,
            "supported32BitsABIs": abis_32,
            "supported64BitsABIs": abis_64,
            "appVersion": CLIENT,
            "rooted": 0,
            "isTV": 0,
        })
    }
}
