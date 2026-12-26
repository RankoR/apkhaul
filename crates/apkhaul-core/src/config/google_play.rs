use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Secret, StoreLayer};

/// Name of the table with these options, and the ID of the store.
pub(crate) const GOOGLE_PLAY: &str = "google-play";

/// Effective options that only Google Play has.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GooglePlayConfig {
    /// Email of the account that the AAS token belongs to.
    pub email: Option<String>,
    /// Long-lived token that a new auth token is requested with. It is used if both are set.
    pub aas_token: Option<Secret>,
    /// Short-lived token for the requests to the store. It needs no email.
    pub auth_token: Option<Secret>,
    /// Accept the terms of service of Google Play in the name of the account.
    pub accept_tos: bool,
    /// Name of a device in `device_properties_file`, or else of a built-in one.
    pub device: Option<String>,
    /// File that describes devices in the format of Aurora Store and `gpapi`.
    pub device_properties_file: Option<PathBuf>,
    /// Language of the device, such as `en_US`.
    pub locale: String,
    /// Time zone of the device, such as `Europe/Berlin`.
    pub timezone: String,
    /// Accept packages that consist of split APKs. Without this, such a package is an error, because
    /// the base APK alone can't be installed.
    pub split_apk: bool,
    /// Also return profiles for ahead-of-time compilation.
    pub include_dex_metadata: bool,
    /// Also return expansion files (OBB).
    pub include_additional_files: bool,
}

impl GooglePlayConfig {
    pub(crate) const fn has_token(&self) -> bool {
        self.aas_token.is_some() || self.auth_token.is_some()
    }
}

/// Options that only Google Play has, see [`GooglePlayConfig`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(missing_docs, reason = "documented in GooglePlayConfig")]
pub struct GooglePlayLayer {
    pub email: Option<String>,
    pub aas_token: Option<Secret>,
    pub auth_token: Option<Secret>,
    pub accept_tos: Option<bool>,
    pub device: Option<String>,
    pub device_properties_file: Option<PathBuf>,
    pub locale: Option<String>,
    pub timezone: Option<String>,
    pub split_apk: Option<bool>,
    pub include_dex_metadata: Option<bool>,
    pub include_additional_files: Option<bool>,
}

impl GooglePlayLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        let (email, aas_token, auth_token) = merge_credentials(&self, &upper);
        // The name of a device in one file means nothing in another.
        let lower_device = self
            .device
            .filter(|_| upper.device_properties_file.is_none());
        Self {
            email,
            aas_token,
            auth_token,
            accept_tos: upper.accept_tos.or(self.accept_tos),
            device: upper.device.or(lower_device),
            device_properties_file: upper.device_properties_file.or(self.device_properties_file),
            locale: upper.locale.or(self.locale),
            timezone: upper.timezone.or(self.timezone),
            split_apk: upper.split_apk.or(self.split_apk),
            include_dex_metadata: upper.include_dex_metadata.or(self.include_dex_metadata),
            include_additional_files: upper
                .include_additional_files
                .or(self.include_additional_files),
        }
    }

    const fn has_token(&self) -> bool {
        self.aas_token.is_some() || self.auth_token.is_some()
    }
}

/// Picks the tokens of one layer and an email that can belong to them.
///
/// Tokens of two layers are never mixed, so that a lower AAS token can't win over an upper auth
/// token. An email and a token come from different layers only if one of the layers has nothing but
/// the email and the other one nothing but the token, or if both name the same email. Otherwise
/// they belong to different accounts.
fn merge_credentials(
    lower: &GooglePlayLayer,
    upper: &GooglePlayLayer,
) -> (Option<String>, Option<Secret>, Option<Secret>) {
    let tokens = |layer: &GooglePlayLayer| (layer.aas_token.clone(), layer.auth_token.clone());
    let other_account = match (&lower.email, &upper.email) {
        (Some(lower), Some(upper)) => !lower.eq_ignore_ascii_case(upper),
        _ => false,
    };
    let (aas_token, auth_token) = if upper.has_token() || other_account {
        tokens(upper)
    } else {
        tokens(lower)
    };
    let lower_email = lower
        .email
        .clone()
        .filter(|_| !(upper.has_token() && lower.has_token()));
    let email = upper.email.clone().or(lower_email);
    (email, aas_token, auth_token)
}

impl From<GooglePlayLayer> for GooglePlayConfig {
    fn from(layer: GooglePlayLayer) -> Self {
        Self {
            email: layer.email,
            aas_token: layer.aas_token,
            auth_token: layer.auth_token,
            accept_tos: layer.accept_tos.unwrap_or(false),
            device: layer.device,
            device_properties_file: layer.device_properties_file,
            locale: layer.locale.unwrap_or_else(|| "en_US".to_owned()),
            timezone: layer.timezone.unwrap_or_else(|| "UTC".to_owned()),
            split_apk: layer.split_apk.unwrap_or(true),
            include_dex_metadata: layer.include_dex_metadata.unwrap_or(false),
            include_additional_files: layer.include_additional_files.unwrap_or(true),
        }
    }
}

/// The `[stores.google-play]` table, which also has the options that every store has.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
pub(super) struct GooglePlayTable {
    proxy: Option<super::ProxyUrl>,
    max_concurrent_requests: Option<std::num::NonZeroU16>,
    min_request_interval_ms: Option<std::num::NonZeroU32>,
    email: Option<String>,
    aas_token: Option<Secret>,
    auth_token: Option<Secret>,
    accept_tos: Option<bool>,
    device: Option<String>,
    device_properties_file: Option<PathBuf>,
    locale: Option<String>,
    timezone: Option<String>,
    split_apk: Option<bool>,
    include_dex_metadata: Option<bool>,
    include_additional_files: Option<bool>,
}

impl From<GooglePlayTable> for (StoreLayer, GooglePlayLayer) {
    fn from(table: GooglePlayTable) -> Self {
        let common = StoreLayer {
            proxy: table.proxy,
            max_concurrent_requests: table.max_concurrent_requests,
            min_request_interval_ms: table.min_request_interval_ms,
        };
        let own = GooglePlayLayer {
            email: table.email,
            aas_token: table.aas_token,
            auth_token: table.auth_token,
            accept_tos: table.accept_tos,
            device: table.device,
            device_properties_file: table.device_properties_file,
            locale: table.locale,
            timezone: table.timezone,
            split_apk: table.split_apk,
            include_dex_metadata: table.include_dex_metadata,
            include_additional_files: table.include_additional_files,
        };
        (common, own)
    }
}
