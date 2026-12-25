//! What the store's website says about whether an app is offered.
//!
//! The website asks the undocumented `POST dc_pcyyb_official` for the parts of its pages. What is
//! written here comes from the answers for more than 20 packages on 2026-12-25. This is the part with
//! the download button of an app, and it has many more fields:
//!
//! ```text
//! {
//!   "ret": 0,
//!   "data": {                            null if `ret` isn't 0
//!     "components": [{                   empty if the layout is unknown
//!       "cardId": "yybn_game_basic_info",
//!       "data": {
//!         "itemData": [{                 see below for an unknown package
//!           "pkg_name": "<id>",
//!           "version_name": "2.11.1",    can be "" if the app isn't offered
//!           "is_booking": "0",           "1" if the app can only be preordered
//!           "download_url": "http://…"   "" if there is nothing to download
//!         }]
//!       },
//!       "errors": [],
//!       "sourceErrors": []
//!     }],
//!     "errors": []
//!   }
//! }
//! ```
//!
//! - The answer depends on `deviceInfo`: with the values of a desktop (1 and 3), `download_url` is empty
//!   even for an app that the website offers.
//! - For a package that the website doesn't have, `itemData` is empty or has more than 20 other apps.
//! - The version was always the one that the API with the description of the file names.
//! - The size and the MD5 are those of another file for some games, so nothing about the file is taken
//!   from here.

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use crate::model::PackageId;
use crate::{Error, Result};

const LAYOUT: &str = "yybn_game_basic_info";

#[derive(Deserialize)]
struct Answer {
    ret: i64,
    data: Option<Page>,
}

#[derive(Deserialize)]
struct Page {
    components: Vec<Component>,
    errors: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Component {
    card_id: String,
    data: Items,
    errors: Vec<IgnoredAny>,
    source_errors: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Items {
    item_data: Vec<App>,
}

#[derive(Deserialize)]
struct App {
    pkg_name: String,
    version_name: String,
    is_booking: String,
    download_url: String,
}

/// The request for the part with the download button of an app. The API refuses one without `cmd`,
/// `authInfo`, or `scene`.
pub(super) fn question(app_id: &PackageId) -> Value {
    json!({
        "head": {
            "cmd": "dc_pcyyb_official",
            "authInfo": { "businessId": "AuthName" },
            "deviceInfo": { "platformType": 2, "platform": 1 },
            "hostAppInfo": { "scene": "game_detail" },
        },
        "body": {
            "bid": "yybhome",
            "layout": LAYOUT,
            "listS": { "pkgname": { "repStr": [app_id.as_str()] } },
        },
    })
}

/// Name of the version that the website offers for download. The errors don't repeat what it says,
/// because it could be a URL.
pub(super) fn offered_version(answer: &[u8], app_id: &PackageId) -> Result<String> {
    let answer: Answer = crate::json::parse("answer from the website of Tencent MyApp", answer)?;
    if answer.ret != 0 {
        return Err(malformed(&format!("has the error code {}", answer.ret)));
    }
    let page = answer.data.ok_or_else(|| malformed("has no data"))?;
    let Ok([component]) = <[Component; 1]>::try_from(page.components) else {
        return Err(malformed("doesn't have exactly one part"));
    };
    if component.card_id != LAYOUT {
        return Err(malformed("has another part of the page"));
    }
    let errors = [&page.errors, &component.errors, &component.source_errors];
    let failed = errors.iter().any(|errors| !errors.is_empty());
    let apps = component.data.item_data.into_iter();
    let mut apps = apps.filter(|app| app.pkg_name == app_id.as_str());
    let app = match (apps.next(), apps.next()) {
        (Some(app), None) => app,
        // Without this, a failure behind the website would look like an app that it doesn't have.
        (None, _) if failed => {
            return Err(malformed("reports an error instead of the app"));
        }
        (None, _) => {
            return Err(Error::Unsupported(format!(
                "the website of Tencent MyApp doesn't have {app_id}, although the store knows it"
            )));
        }
        _ => return Err(malformed("has the app more than once")),
    };
    match app.is_booking.as_str() {
        "0" if app.download_url.is_empty() => Err(Error::Unsupported(format!(
            "Tencent MyApp doesn't offer {app_id} for download"
        ))),
        "0" if app.version_name.is_empty() => Err(malformed("names no version")),
        "0" => Ok(app.version_name),
        "1" => Err(Error::Unsupported(format!(
            "{app_id} can only be preordered at Tencent MyApp"
        ))),
        _ => Err(malformed("doesn't say whether the app can be downloaded")),
    }
}

fn malformed(why: &str) -> Error {
    Error::Parse(format!(
        "the answer from the website of Tencent MyApp {why}"
    ))
}
