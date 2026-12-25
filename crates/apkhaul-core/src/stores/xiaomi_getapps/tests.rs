mod api;
mod resolve;
mod signature;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use url::Url;

use super::XiaomiGetApps;
use super::api::Endpoints;
use crate::model::{Abi, PackageId, ResolveQuery, ResolvedRelease, VersionQuery};
use crate::store::Store;
use crate::tests::server::{Reply, Request, Server, client, config, part};
use crate::tests::zip::Zip;
use crate::{Error, Result};

const PACKAGE: &str = "org.example.app";
const ID: u64 = 1122;
const OTHER_ID: u64 = 2211;

fn package() -> PackageId {
    PACKAGE.parse().unwrap()
}

/// A build in one of the stores.
#[derive(Clone)]
struct Sample {
    name: &'static str,
    code: i64,
    /// Main ABIs of the devices that the store offers it to.
    devices: Vec<Abi>,
    min_sdk: u32,
    /// Native code in the file.
    abis: Vec<Abi>,
    has_ranges: bool,
}

/// A build with code for these ABIs, which the store offers to devices with them.
fn sample(name: &'static str, code: i64, abis: &[Abi]) -> Sample {
    Sample {
        name,
        code,
        devices: abis.to_vec(),
        min_sdk: 21,
        abis: abis.to_vec(),
        has_ranges: true,
    }
}

impl Sample {
    fn offered_to(self, devices: &[Abi]) -> Self {
        Self {
            devices: devices.to_vec(),
            ..self
        }
    }

    fn min_sdk(self, min_sdk: u32) -> Self {
        Self { min_sdk, ..self }
    }

    fn without_ranges(self) -> Self {
        Self {
            has_ranges: false,
            ..self
        }
    }

    fn content(&self) -> Vec<u8> {
        let manifest = Zip::new().stored("AndroidManifest.xml", "");
        let zip = self.abis.iter().fold(manifest, |zip, abi| {
            zip.stored(format!("lib/{abi}/libapp.so"), "")
        });
        zip.build()
    }

    fn md5(&self) -> String {
        format!("{:032x}", self.code)
    }

    fn download(&self, id: u64, host: &str) -> Value {
        json!({
            "id": id,
            "packageName": PACKAGE,
            "versionName": self.name,
            "versionCode": self.code,
            "downloadCtl": 0,
            "fitness": 0,
            "obb": [],
            "hosts": [host],
            "host": host,
            "apks": [{
                "module": "main",
                "type": "standalone",
                "url": self.code.to_string(),
                "hash": self.md5(),
                "size": self.content().len(),
            }],
        })
    }
}

/// Changes an answer to a download request.
type Edit = fn(&mut Value);

/// What the two stores have of the package. Each of them has another ID for it.
#[derive(Clone)]
struct Stores {
    china: Vec<Sample>,
    global: Vec<Sample>,
    /// Where the global store offers it.
    countries: Vec<&'static str>,
    edit: Edit,
}

impl Stores {
    fn china(samples: &[Sample]) -> Self {
        Self {
            china: samples.to_vec(),
            global: Vec::new(),
            countries: Vec::new(),
            edit: |_| {},
        }
    }

    fn global(samples: &[Sample], countries: &[&'static str]) -> Self {
        Self {
            china: Vec::new(),
            global: samples.to_vec(),
            countries: countries.to_vec(),
            edit: |_| {},
        }
    }

    fn edited(self, edit: Edit) -> Self {
        Self { edit, ..self }
    }

    fn answer(&self, request: &Request) -> Reply {
        let url = target(request);
        let host = format!("http://{}/files/", request.header("host").unwrap());
        let parameters: HashMap<_, _> = url.query_pairs().into_owned().collect();
        let reply = |answer: Value| Reply::new(200, answer.to_string());
        if let Some(file) = url.path().strip_prefix("/files/") {
            let mut samples = self.china.iter().chain(&self.global);
            let Some(sample) = samples.find(|sample| sample.code.to_string() == file) else {
                return Reply::new(404, "");
            };
            return if sample.has_ranges {
                part(&sample.content(), request)
            } else {
                Reply::new(200, sample.content())
            };
        }
        let newest = |samples: &[Sample]| {
            let newest = samples.iter().max_by_key(|sample| sample.code)?;
            Some((newest.name, newest.code))
        };
        match url.path() {
            "/china/lookup" => match newest(&self.china) {
                Some((name, code)) => reply(json!({
                    "invalidPackage": [],
                    "listApp": [app(ID, name, code)],
                })),
                None => reply(json!({ "invalidPackage": [PACKAGE], "listApp": [] })),
            },
            "/global/lookup" => match newest(&self.global) {
                Some((name, code)) if self.countries.contains(&&*parameters["lo"]) => {
                    reply(json!({ "host": "", "app": app(OTHER_ID, name, code) }))
                }
                _ => reply(json!({ "host": "" })),
            },
            path => {
                let mut answer = if path == format!("/china/download/{ID}") {
                    china_download(&self.china, &parameters, &host)
                } else {
                    assert_eq!(path, format!("/global/download/{OTHER_ID}"));
                    global_download(&self.global, &parameters, &host)
                };
                (self.edit)(&mut answer);
                reply(answer)
            }
        }
    }
}

fn app(id: u64, name: &str, code: i64) -> Value {
    json!({ "packageName": PACKAGE, "appId": id, "versionName": name, "versionCode": code })
}

/// Why a device can't run a build: `filterCode`, and the words in Chinese and in other languages.
type Reason = (i64, &'static str, &'static str);

const CPU: Reason = (6, "您的CPU类型", "CPU type");
const ANDROID: Reason = (7, "您的安卓版本", "Android version");

/// The best of the builds for a device, or else the newest one.
fn select<'a>(
    samples: &'a [Sample],
    parameters: &HashMap<String, String>,
) -> Option<(&'a Sample, Option<Reason>)> {
    let device: Abi = parameters["cpuArchitecture"].parse().unwrap();
    assert_ne!(device, Abi::Universal, "this isn't the ABI of a device");
    let sdk: u32 = parameters["sdk"].parse().unwrap();
    let obstacle = |sample: &Sample| {
        if !sample.devices.is_empty() && !sample.devices.contains(&device) {
            Some(CPU)
        } else {
            (sample.min_sdk > sdk).then_some(ANDROID)
        }
    };
    let candidates = samples.iter().map(|sample| (sample, obstacle(sample)));
    candidates.max_by_key(|(sample, obstacle)| (obstacle.is_none(), sample.code))
}

fn china_download(samples: &[Sample], parameters: &HashMap<String, String>, host: &str) -> Value {
    if !parameters.contains_key("_s") {
        return json!({ "id": 0, "downloadCtl": 3, "asscMsg": "接口刷量", "hosts": [] });
    }
    let version = parameters.get("targetVersionCode");
    let is_target = |sample: &&Sample| version.is_none_or(|it| *it == sample.code.to_string());
    let samples: Vec<_> = samples.iter().filter(is_target).cloned().collect();
    match select(&samples, parameters) {
        None => json!({
            "id": 0, "fitness": 1, "unfitnessDesc": "到下载版本", "host": host, "hosts": [host],
        }),
        Some((sample, obstacle)) => {
            let mut answer = sample.download(ID, host);
            if let Some((code, chinese, english)) = obstacle {
                let is_chinese = parameters["la"] == "zh";
                answer["fitness"] = json!(1);
                answer["filterCode"] = json!(code);
                answer["unfitnessDesc"] = json!(if is_chinese { chinese } else { english });
            }
            answer
        }
    }
}

/// This store gives no reasons, ignores a requested version, and needs no signature.
fn global_download(samples: &[Sample], parameters: &HashMap<String, String>, host: &str) -> Value {
    for name in ["_n", "_s", "_v"] {
        assert!(!parameters.contains_key(name), "{name}");
    }
    match select(samples, parameters) {
        Some((sample, None)) => sample.download(OTHER_ID, host),
        _ => json!({
            "id": 0, "fitness": 0, "versionCode": 0, "obb": [], "host": host,
            "apks": [{ "module": "main", "type": "standalone", "size": 0 }],
        }),
    }
}

fn target(request: &Request) -> Url {
    let (_, target) = request.line.split_once(' ').unwrap();
    format!("http://store.example{target}").parse().unwrap()
}

fn endpoints(server: &Server) -> Endpoints {
    let url = |path| server.url(path).to_string();
    Endpoints {
        china_lookup: url("/china/lookup?lo=CN"),
        china_download: url("/china/download/"),
        global_lookup: url("/global/lookup"),
        global_download: url("/global/download/"),
        is_encrypted: false,
    }
}

fn adapter(server: &Server, options: &str) -> XiaomiGetApps {
    let config = config(options);
    XiaomiGetApps::at(endpoints(server), &config, client(&config))
}

async fn start(stores: Stores) -> Server {
    let stores = Arc::new(stores);
    Server::start(move |_, request| stores.answer(request)).await
}

/// Resolves a query and returns the paths of the requests too.
async fn resolve(stores: Stores, query: &ResolveQuery) -> (Result<ResolvedRelease>, Vec<String>) {
    let server = start(stores).await;
    let result = adapter(&server, "").resolve(&package(), query).await;
    (result, paths(&server))
}

fn paths(server: &Server) -> Vec<String> {
    let requests = server.requests();
    requests
        .iter()
        .map(|it| target(it).path().to_owned())
        .collect()
}

/// Query for the latest version.
fn abis(abis: &[Abi]) -> ResolveQuery {
    ResolveQuery {
        abis: abis.to_vec(),
        ..ResolveQuery::default()
    }
}

fn named(name: &str) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionName(name.into()),
        ..ResolveQuery::default()
    }
}

fn coded(code: i64) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionCode(code),
        ..ResolveQuery::default()
    }
}

/// A query with everything else of `query` for an older device.
fn with_sdk(sdk: u32, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        target_sdk: Some(sdk),
        ..query
    }
}

fn in_country(country: &str) -> ResolveQuery {
    ResolveQuery {
        region: Some(country.into()),
        ..ResolveQuery::default()
    }
}

fn code(result: Result<ResolvedRelease>) -> i64 {
    result.unwrap().variants[0].version_code.unwrap()
}

fn is_arch_not_available(result: Result<ResolvedRelease>, abis: &[Abi]) -> bool {
    matches!(result, Err(Error::ArchNotAvailable { package, requested })
        if package.as_str() == PACKAGE && requested == abis)
}

fn is_version_not_found(result: Result<ResolvedRelease>, query: &ResolveQuery) -> bool {
    matches!(result, Err(Error::VersionNotFound { package, version })
        if package.as_str() == PACKAGE && version == query.version)
}
