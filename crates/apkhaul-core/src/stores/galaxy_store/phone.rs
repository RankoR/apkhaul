use crate::config::GalaxyStoreConfig;
use crate::model::Abi;
use crate::{Error, Result};

/// A model for each range of API levels, by the lowest one.
///
/// The store has a list of models for every build, and a new phone isn't in those of builds for the
/// Android versions before it. For each model here, it offered builds at two or three levels of the
/// range on 2026-12-25.
const MODELS: [(u32, &str); 4] = [
    (36, "SM-S948B"),
    (30, "SM-G998B"),
    (28, "SM-G975F"),
    (24, "SM-G950F"),
];
/// Model for the API levels before those.
const OLDEST_MODEL: &str = "SM-G900F";

/// The phone that the store chooses a build for.
#[derive(Clone, Copy, Debug)]
pub(super) struct Phone<'a> {
    pub(super) model: &'a str,
    pub(super) sdk: u32,
    /// Whether `sdk` comes from the query and not from the configuration.
    pub(super) is_sdk_requested: bool,
    pub(super) options: &'a GalaxyStoreConfig,
}

impl<'a> Phone<'a> {
    pub(super) fn new(options: &'a GalaxyStoreConfig, target_sdk: Option<u32>) -> Self {
        let sdk = target_sdk.unwrap_or(options.sdk);
        let model = options.device.as_deref().unwrap_or_else(|| {
            let mut models = MODELS.iter();
            let model = models.find(|(lowest, _)| sdk >= *lowest);
            model.map_or(OLDEST_MODEL, |(_, model)| model)
        });
        Self {
            model,
            sdk,
            is_sdk_requested: target_sdk.is_some(),
            options,
        }
    }
}

/// Checks the options that the store would misunderstand or refuse if they are malformed.
pub(super) fn check(options: &GalaxyStoreConfig) -> Result<()> {
    let expect = |is_valid: bool, name: &str, value: &str| {
        let message = || format!("invalid {name} {value:?} for the Galaxy Store");
        is_valid
            .then_some(())
            .ok_or_else(|| Error::InvalidConfig(message()))
    };
    let is_number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let is_code = |text: &str| {
        let mut bytes = text.bytes();
        bytes.all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
    };
    let GalaxyStoreConfig { mcc, mnc, csc, .. } = options;
    if let Some(device) = &options.device {
        let is_model = matches!(device.len(), 1..=32) && device.split('-').all(is_code);
        expect(is_model, "device", device)?;
    }
    expect(mcc.len() == 3 && is_number(mcc), "mcc", mcc)?;
    expect(matches!(mnc.len(), 2 | 3) && is_number(mnc), "mnc", mnc)?;
    expect(csc.len() == 3 && is_code(csc), "csc", csc)?;
    let is_arm = matches!(options.arch, Abi::Arm64V8a | Abi::ArmeabiV7a);
    expect(is_arm, "arch", options.arch.as_str())
}
