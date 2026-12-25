mod api;
mod resolve;

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::{Digest as _, Md5};
use serde_json::{Value, json};

use super::TapTap;
use super::api::Api;
use crate::config::TapTapRegion;
use crate::error::describe;
use crate::model::{Abi, PackageId};
use crate::tests::server::{Reply, Request, Server, client, config, part};
use crate::tests::zip::Zip;
use crate::{Error, Result};

const PACKAGE: &str = "org.example.game";
const NOW: u64 = 1_766_600_000;
/// Part of all URLs that must stay secret.
const SECRET: &str = "hunter2";

const PAGE: &str = "/app/v1/mini-multi-get";
const APK: &str = "/apk/v1/detail";
const BUNDLE_PAGE: &str = "/i/app/v5/detail";
const BUNDLE: &str = "/aab/v1/detail-with-device";

fn package() -> PackageId {
    PACKAGE.parse().unwrap()
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW)
}

/// An APK with code for these ABIs.
fn apk(abis: &[Abi]) -> Vec<u8> {
    let manifest = Zip::new().stored("AndroidManifest.xml", "");
    let zip = abis.iter().fold(manifest, |zip, abi| {
        zip.stored(format!("lib/{abi}/libgame.so"), "")
    });
    zip.build()
}

/// What the store has for the package.
#[derive(Clone, Default)]
struct Game {
    apk: Vec<u8>,
    obbs: Vec<(String, Vec<u8>)>,
    /// The splits for each ABI by their short names. If there are any, the game is an app bundle.
    bundles: BTreeMap<&'static str, Vec<(String, Vec<u8>)>>,
}

impl Game {
    fn of_apk(abis: &[Abi]) -> Self {
        Self {
            apk: apk(abis),
            ..Self::default()
        }
    }

    /// An app bundle with one split for each of the ABIs, and one for a language.
    fn of_bundle(abis: &[Abi]) -> Self {
        let bundles = abis.iter().map(|abi| {
            let config = abi.as_str().replace('-', "_");
            let native = (format!("config.{config}"), format!("code for {abi}").into());
            (
                abi.as_str(),
                vec![("config.en".into(), b"en".into()), native],
            )
        });
        Self {
            bundles: bundles.collect(),
            ..Self::of_apk(&[])
        }
    }

    fn describe(&self, splits: Option<&[(String, Vec<u8>)]>, with_urls: bool) -> Value {
        let file = |name: String, content: &[u8]| {
            let mut file = json!({ "name": name, "size": content.len(), "md5": md5(content) });
            if with_urls {
                file["download"] = format!("http://HOST/files/{name}?sign={SECRET}").into();
            }
            file
        };
        let mut apk = file(format!("{PACKAGE}-87.apk"), &self.apk);
        apk["version_code"] = 87.into();
        apk["version_name"] = "3.65".into();
        // The store leaves out some ABIs.
        apk["native_code"] = json!(["armeabi-v7a"]);
        let mut build = json!({ "apk": apk, "api_level": 21, "target_sdk_version": 35 });
        match splits {
            None => build["apk_id"] = 1_097_269.into(),
            Some(splits) => {
                build["aab_id"] = 868_605.into();
                build["splits"] = splits
                    .iter()
                    .map(|(name, content)| file(format!("{PACKAGE}-87.{name}.apk"), content))
                    .collect();
            }
        }
        if !self.obbs.is_empty() {
            let obbs = self.obbs.iter();
            build["obbs"] = obbs
                .map(|(name, content)| file(name.clone(), content))
                .collect();
        }
        build
    }

    /// The `data` of an answer.
    fn answer(&self, path: &str, parameters: &BTreeMap<String, String>) -> Value {
        let price = json!({ "taptap_current": "", "discount_rate": 0 });
        let first = self.bundles.values().next().map(Vec::as_slice);
        match path {
            PAGE => {
                assert_eq!(parameters["identifiers"], PACKAGE);
                let mut page = json!({
                    "id": 45822,
                    "identifier": PACKAGE,
                    "button_flag": 1,
                    "price": price,
                    "uri": {},
                    "can_view": true,
                });
                if first.is_none() {
                    page["download"] = self.describe(None, false);
                }
                json!({ "list": [page] })
            }
            APK => {
                assert_eq!(parameters["id"], "1097269");
                self.describe(None, true)
            }
            BUNDLE_PAGE => {
                assert_eq!(parameters["identifier"], PACKAGE);
                let download = self.describe(first, false);
                json!({ "app": { "identifier": PACKAGE, "price": price, "download": download } })
            }
            BUNDLE => {
                assert_eq!(parameters["id"], "868605");
                match self.bundles.get(parameters["abi"].as_str()) {
                    Some(splits) => self.describe(Some(splits), true),
                    None => json!({ "aab_id": 868_605 }),
                }
            }
            _ => panic!("{path}"),
        }
    }

    fn file(&self, name: &str) -> Vec<u8> {
        let short = name.strip_prefix(&format!("{PACKAGE}-87."));
        let short = short.and_then(|name| name.strip_suffix(".apk"));
        let mut files = self.bundles.values().flatten().chain(&self.obbs);
        let file = files.find(|(known, _)| known == name || Some(known.as_str()) == short);
        file.map_or_else(|| self.apk.clone(), |(_, content)| content.clone())
    }
}

fn md5(content: &[u8]) -> String {
    let digest = Md5::digest(content);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Path of a request without the directory of the store, and all its parameters.
fn parse(request: &Request) -> (String, BTreeMap<String, String>) {
    let (_, target) = request.line.split_once(' ').unwrap();
    let url = url::Url::parse(&format!("http://host{target}")).unwrap();
    let form = url::form_urlencoded::parse(&request.body);
    let parameters = url
        .query_pairs()
        .into_owned()
        .chain(form.into_owned())
        .collect();
    let path = url.path();
    let path = path.strip_prefix("/global").or(path.strip_prefix("/cn"));
    (path.unwrap_or(url.path()).to_owned(), parameters)
}

fn success(data: &Value) -> Value {
    json!({ "data": data, "now": NOW, "success": true })
}

fn refusal(error: &str) -> Value {
    json!({
        "data": {
            "code": -1,
            "msg": format!("because of {SECRET}"),
            "error": error,
            "error_description": format!("because of {SECRET}"),
        },
        "now": NOW,
        "success": false,
    })
}

/// Checks a signature the way the store seems to do it, with the parameters in the order of their
/// names.
fn is_signed(parameters: &BTreeMap<String, String>) -> bool {
    let mut parameters = parameters.clone();
    let (Some(client), Some(signature)) = (parameters.remove("X-UA"), parameters.remove("sign"))
    else {
        return false;
    };
    let mut text = format!("X-UA={client}");
    for (name, value) in &parameters {
        text += &format!("&{name}={value}");
    }
    text += "PeCkE6Fu0B10Vm9BKfPfANwCUAn5POcs";
    parameters["time"] == NOW.to_string() && signature == md5(text.as_bytes())
}

/// Starts a store. `change` can modify the `data` of an answer: it gets the number of the request,
/// the path, and the data.
async fn start(
    game: Game,
    change: impl Fn(usize, &str, &mut Value) + Send + Sync + 'static,
) -> (Server, TapTap) {
    let seen = Mutex::new(HashSet::new());
    let server = Server::start(move |number, request| {
        let (path, parameters) = parse(request);
        if let Some(name) = path.strip_prefix("/files/") {
            let content = game.file(name);
            return match request.header("range") {
                Some(_) => part(&content, request),
                None => Reply::new(200, content),
            };
        }
        if path != BUNDLE_PAGE {
            if !is_signed(&parameters) {
                return Reply::new(400, refusal("invalid_request").to_string());
            }
            if !seen.lock().unwrap().insert(parameters["sign"].clone()) {
                return Reply::new(400, refusal("replay_attacks").to_string());
            }
        }
        let mut data = game.answer(&path, &parameters);
        change(number, &path, &mut data);
        let host = request.header("host").unwrap();
        Reply::new(200, success(&data).to_string().replace("HOST", host))
    })
    .await;
    let store = store(&server);
    (server, store)
}

/// An adapter for a server without TLS, on which the two stores are directories.
fn store(server: &Server) -> TapTap {
    let address = |region: &str| server.url(region).to_string();
    let mut api = Api::new(client(&config("")));
    api.cn = address("/cn");
    api.global = address("/global");
    api.secure = Ok;
    api.now = now;
    TapTap {
        api,
        region: TapTapRegion::Global,
    }
}

/// Paths of the requests that the server got.
fn paths(server: &Server) -> Vec<String> {
    let requests = server.requests();
    requests.iter().map(|request| parse(request).0).collect()
}

/// Message of an error, which must not repeat what the store says.
fn message<T: std::fmt::Debug>(result: Result<T>) -> (Error, String) {
    let error = result.unwrap_err();
    let message = describe(&error);
    assert!(!message.contains(SECRET), "{message}");
    assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
    (error, message)
}
