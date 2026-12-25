use std::collections::BTreeMap;
use std::path::Path;

use super::proto::{AndroidBuild, AndroidCheckin, DeviceConfiguration, DeviceFeature};
use crate::config::GooglePlayConfig;
use crate::model::Abi;
use crate::{Error, Result};

const BUILT_IN: &str = include_str!("devices.properties");
/// Section of the properties before the first header. Aurora Store exports a file without one.
const UNNAMED: &str = "default";

const REQUIRED: [&str; 14] = [
    "Build.DEVICE",
    "Build.HARDWARE",
    "Build.ID",
    "Build.MODEL",
    "Build.PRODUCT",
    "Build.VERSION.RELEASE",
    SDK,
    "Features",
    "GL.Extensions",
    "GSF.version",
    "Locales",
    PLATFORMS,
    "Vending.version",
    "Vending.versionString",
];
const NUMBERS: [&str; 10] = [
    SDK,
    "GL.Version",
    "GSF.version",
    "Keyboard",
    "Navigation",
    "Screen.Density",
    "Screen.Height",
    "Screen.Width",
    "ScreenLayout",
    "TouchScreen",
];
const FLAGS: [&str; 2] = ["HasFiveWayNavigation", "HasHardKeyboard"];
const SDK: &str = "Build.VERSION.SDK_INT";
const PLATFORMS: &str = "Platforms";

/// A device as the store sees it. The name and the properties are those of `gpapi`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Device {
    pub(super) name: String,
    properties: BTreeMap<String, String>,
}

/// The devices that a query can choose from.
#[derive(Debug)]
pub(super) struct Devices {
    first: Device,
    others: Vec<Device>,
}

impl Devices {
    /// Takes the configured device, or all built-in ones if there is none.
    pub(super) fn from_config(config: &GooglePlayConfig) -> Result<Self> {
        let own = match &config.device_properties_file {
            Some(path) => read(path)?,
            None => Vec::new(),
        };
        let built_in = parse(BUILT_IN).map_err(Error::InvalidConfig)?;
        let mut devices = match (&config.device, own.len()) {
            (Some(name), _) => {
                let known: Vec<_> = own.into_iter().chain(built_in).collect();
                let names = names(&known);
                let chosen = known.into_iter().find(|device| device.name == *name);
                vec![chosen.ok_or_else(|| {
                    Error::InvalidConfig(format!(
                        "unknown device {name:?}, expected one of {names}"
                    ))
                })?]
            }
            (None, 0) => built_in,
            (None, 1) => own,
            (None, _) => {
                return Err(Error::InvalidConfig(format!(
                    "the device properties file has several devices, choose one of {}",
                    names(&own)
                )));
            }
        }
        .into_iter();
        let first = devices
            .next()
            .ok_or_else(|| Error::InvalidConfig("there are no devices".into()))?;
        Ok(Self {
            first,
            others: devices.collect(),
        })
    }

    /// A device that only runs what the query accepts. The store then has nothing else to offer.
    pub(super) fn for_query(&self, abis: &[Abi], sdk: Option<u32>) -> Result<Device> {
        // A build without native code runs on every device.
        let platforms: Vec<_> = abis.iter().filter(|abi| **abi != Abi::Universal).collect();
        let supports = |device: &&Device, abi: &Abi| {
            let mut platforms = device.list(PLATFORMS);
            platforms.any(|platform| platform == abi.as_str())
        };
        let preferred = platforms.first().and_then(|abi| {
            let mut devices = std::iter::once(&self.first).chain(&self.others);
            devices.find(|device| supports(device, abi))
        });
        let mut device = preferred.unwrap_or(&self.first).clone();
        if !platforms.is_empty() {
            let platforms: Vec<_> = platforms.iter().map(|abi| abi.as_str()).collect();
            device.set(PLATFORMS, platforms.join(","));
        }
        if let Some(sdk) = sdk.filter(|sdk| device.get(SDK) != sdk.to_string()) {
            let release = release(sdk).ok_or_else(|| {
                Error::Unsupported(format!("Google Play for a device with API level {sdk}"))
            })?;
            device.set(SDK, sdk.to_string());
            device.set("Build.VERSION.RELEASE", release.to_owned());
        }
        Ok(device)
    }
}

impl Device {
    fn new(name: String, properties: BTreeMap<String, String>) -> Result<Self, String> {
        let device = Self { name, properties };
        let wrong = |key: &str, what| format!("{key} of device {:?} {what}", device.name);
        for key in REQUIRED {
            if device.get(key).is_empty() {
                return Err(wrong(key, "is missing"));
            }
        }
        for (key, value) in &device.properties {
            if NUMBERS.contains(&key.as_str()) && value.parse::<i32>().is_err() {
                return Err(wrong(key, "is not a number"));
            }
            if FLAGS.contains(&key.as_str()) && value.parse::<bool>().is_err() {
                return Err(wrong(key, "is neither true nor false"));
            }
            // Some of them go into headers.
            if value.chars().any(char::is_control) {
                return Err(wrong(key, "has a control character"));
            }
        }
        Ok(device)
    }

    fn set(&mut self, key: &str, value: String) {
        self.properties.insert(key.to_owned(), value);
    }

    fn text(&self, key: &str) -> Option<String> {
        self.properties.get(key).cloned()
    }

    /// A required property. The others are empty if they are missing.
    pub(super) fn get(&self, key: &str) -> &str {
        self.properties.get(key).map_or("", String::as_str)
    }

    fn number(&self, key: &str) -> Option<i32> {
        self.properties.get(key)?.parse().ok()
    }

    fn flag(&self, key: &str) -> Option<bool> {
        self.properties.get(key)?.parse().ok()
    }

    fn list(&self, key: &str) -> impl Iterator<Item = &str> {
        self.get(key).split(',').filter(|item| !item.is_empty())
    }

    fn texts(&self, key: &str) -> Vec<String> {
        self.list(key).map(str::to_owned).collect()
    }

    /// The mobile network of the SIM card, if there is one.
    pub(super) fn sim_operator(&self) -> Option<&str> {
        self.properties.get("SimOperator").map(String::as_str)
    }

    pub(super) fn sdk(&self) -> &str {
        self.get(SDK)
    }

    pub(super) fn platforms(&self) -> String {
        self.get(PLATFORMS).replace(',', ";")
    }

    /// `User-Agent` of the store app.
    pub(super) fn store_user_agent(&self) -> String {
        format!(
            "Android-Finsky/{} (api=3,versionCode={},sdk={},device={},hardware={},product={},\
             platformVersionRelease={},model={},buildId={},isWideScreen=0,supportedAbis={})",
            self.get("Vending.versionString"),
            self.get("Vending.version"),
            self.sdk(),
            self.get("Build.DEVICE"),
            self.get("Build.HARDWARE"),
            self.get("Build.PRODUCT"),
            self.get("Build.VERSION.RELEASE"),
            self.get("Build.MODEL"),
            self.get("Build.ID"),
            self.platforms(),
        )
    }

    /// `User-Agent` of the service that signs in to the account.
    pub(super) fn auth_user_agent(&self) -> String {
        let (device, build) = (self.get("Build.DEVICE"), self.get("Build.ID"));
        format!("GoogleAuth/1.4 ({device} {build})")
    }

    /// The device for the check-in at this Unix time.
    pub(super) fn checkin(&self, now: i64) -> AndroidCheckin {
        AndroidCheckin {
            build: Some(AndroidBuild {
                id: self.text("Build.FINGERPRINT"),
                product: self.text("Build.HARDWARE"),
                carrier: self.text("Build.BRAND"),
                radio: self.text("Build.RADIO"),
                bootloader: self.text("Build.BOOTLOADER"),
                client: self.text("Client"),
                timestamp: Some(now),
                google_services: self.number("GSF.version"),
                device: self.text("Build.DEVICE"),
                sdk_version: self.number(SDK),
                model: self.text("Build.MODEL"),
                manufacturer: self.text("Build.MANUFACTURER"),
                build_product: self.text("Build.PRODUCT"),
                ota_installed: Some(false),
            }),
            last_checkin_msec: Some(0),
            cell_operator: self.text("CellOperator"),
            sim_operator: self.text("SimOperator"),
            roaming: self.text("Roaming"),
            user_number: Some(0),
        }
    }

    pub(super) fn configuration(&self) -> DeviceConfiguration {
        DeviceConfiguration {
            touch_screen: self.number("TouchScreen"),
            keyboard: self.number("Keyboard"),
            navigation: self.number("Navigation"),
            screen_layout: self.number("ScreenLayout"),
            has_hard_keyboard: self.flag("HasHardKeyboard"),
            has_five_way_navigation: self.flag("HasFiveWayNavigation"),
            screen_density: self.number("Screen.Density"),
            gl_es_version: self.number("GL.Version"),
            system_shared_library: self.texts("SharedLibraries"),
            system_available_feature: self.texts("Features"),
            native_platform: self.texts(PLATFORMS),
            screen_width: self.number("Screen.Width"),
            screen_height: self.number("Screen.Height"),
            system_supported_locale: self.texts("Locales"),
            gl_extension: self.texts("GL.Extensions"),
            device_feature: self
                .list("Features")
                .map(|name| DeviceFeature {
                    name: Some(name.to_owned()),
                    value: Some(0),
                })
                .collect(),
        }
    }
}

fn read(path: &Path) -> Result<Vec<Device>> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
        context: format!("can't read the device properties file {}", path.display()),
        source,
    })?;
    let devices = parse(&text).and_then(|devices| {
        let is_empty = devices.is_empty();
        (!is_empty).then_some(devices).ok_or("no device".into())
    });
    devices.map_err(|message| Error::InvalidConfig(format!("{}: {message}", path.display())))
}

/// Reads sections of `key=value` lines. Unknown keys are ignored, because the files that Aurora
/// Store exports have more of them than the store needs.
fn parse(text: &str) -> Result<Vec<Device>, String> {
    let mut sections: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    for (number, line) in (1..).zip(text.lines()) {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', '!', ';']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|it| it.strip_suffix(']')) {
            if sections.iter().any(|(known, _)| known == name) {
                return Err(format!("line {number}: another device {name:?}"));
            }
            sections.push((name.to_owned(), BTreeMap::new()));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {number}: expected key=value"));
        };
        if sections.is_empty() {
            sections.push((UNNAMED.to_owned(), BTreeMap::new()));
        }
        if let Some((_, properties)) = sections.last_mut() {
            properties.insert(key.trim().to_owned(), unescape(value.trim()));
        }
    }
    sections
        .into_iter()
        .map(|(name, properties)| Device::new(name, properties))
        .collect()
}

/// Removes the backslashes that Java puts before `:`, `=`, `#`, `!`, and a backslash.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(char) = chars.next() {
        let escaped = chars.next_if(|next| char == '\\' && r":=#!\".contains(*next));
        text.push(escaped.unwrap_or(char));
    }
    text
}

fn names(devices: &[Device]) -> String {
    let names: Vec<_> = devices.iter().map(|device| device.name.as_str()).collect();
    names.join(", ")
}

/// Android version of an API level, from
/// <https://source.android.com/docs/setup/reference/build-numbers>.
fn release(sdk: u32) -> Option<&'static str> {
    const OLDEST: u32 = 21;
    const RELEASES: [&str; 17] = [
        "5.0", "5.1", "6.0", "7.0", "7.1", "8.0.0", "8.1.0", "9", "10", "11", "12", "12", "13",
        "14", "15", "16", "17",
    ];
    let index = usize::try_from(sdk.checked_sub(OLDEST)?).ok()?;
    RELEASES.get(index).copied()
}
