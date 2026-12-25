mod devices;
mod installation;
mod login;
mod malformed;
mod resolve;
mod versions;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use reqwest::ClientBuilder;
use serde_json::{Value, json};
use url::Url;
use url::form_urlencoded;

use super::Uptodown;
use super::installation::Installation;
use super::session::{Endpoints, signature};
use crate::Result;
use crate::model::{Abi, PackageId, ResolveQuery, ResolvedRelease, VersionQuery};
use crate::store::Store;
use crate::tests::server::{Reply, Request, Server, client, config};

const PACKAGE: &str = "org.example.app";
const APP: u64 = 4711;

const ARM64: Abi = Abi::Arm64V8a;
const ARM32: Abi = Abi::ArmeabiV7a;
const X64: Abi = Abi::X86_64;

fn package() -> PackageId {
    PACKAGE.parse().unwrap()
}

/// Query for the latest version.
fn abis(abis: &[Abi]) -> ResolveQuery {
    ResolveQuery {
        abis: abis.to_vec(),
        ..ResolveQuery::default()
    }
}

fn all(query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        all_variants: true,
        ..query
    }
}

fn sdk(target_sdk: u32, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        target_sdk: Some(target_sdk),
        ..query
    }
}

fn name(name: &str, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionName(name.into()),
        ..query
    }
}

fn code(code: i64, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionCode(code),
        ..query
    }
}

/// A file in the store.
#[derive(Clone)]
struct Sample {
    name: &'static str,
    code: i64,
    /// Without any, the store doesn't know them.
    abis: Vec<Abi>,
    min_sdk: u32,
    target_sdk: u32,
    kind: &'static str,
    /// Changes how the store describes the file.
    edit: fn(&mut Value),
}

fn apk(name: &'static str, code: i64, abis: &[Abi]) -> Sample {
    Sample {
        name,
        code,
        abis: abis.to_vec(),
        min_sdk: 21,
        target_sdk: 35,
        kind: "apk",
        edit: |_| (),
    }
}

impl Sample {
    fn needs(self, min_sdk: u32) -> Self {
        Self { min_sdk, ..self }
    }

    fn targets(self, target_sdk: u32) -> Self {
        Self { target_sdk, ..self }
    }

    fn edited(self, edit: fn(&mut Value)) -> Self {
        Self { edit, ..self }
    }

    fn supports(&self, abi: &str) -> bool {
        self.abis
            .iter()
            .any(|own| *own == Abi::Universal || own.as_str() == abi)
    }

    fn describe(&self, number: usize) -> Value {
        let mut entry = json!({
            "fileID": file_id(number),
            "version": self.name,
            "versionCode": self.code,
            "sizeInBytes": size(number),
            "size": "9.5 MB",
            "sha256": sha256(number),
            "abi": "several",
            "abis": self.abis,
            "sdkVersion": self.min_sdk,
            "minSDKVersion": "Android + 5.0",
            "densities": "anydpi",
            "requiredFeatures": [],
            "fileType": self.kind,
            "lastUpdate": "19 oct. 2026",
        });
        (self.edit)(&mut entry);
        entry
    }
}

fn file_id(number: usize) -> usize {
    1000 + number
}

fn size(number: usize) -> usize {
    10_000_000 + number
}

fn sha256(number: usize) -> String {
    format!("{number:064x}")
}

fn file_url(number: usize) -> String {
    format!("https://dw.example.org/dwn/secret-{number}")
}

/// More requests than any test needs.
const MAX_REQUESTS: usize = 1000;

type Intercept = Box<dyn Fn(&str, &Request) -> Option<Reply> + Send + Sync>;

/// Selects files the way the real store does.
struct Shop {
    samples: Vec<Sample>,
    details: Value,
    /// Most files in an answer, whatever is asked for.
    page: usize,
    /// Answers instead of the store if it returns something. It gets the path and the query.
    intercept: Intercept,
    /// Number of the only token that is valid.
    token: Mutex<usize>,
    devices: Mutex<HashMap<String, Value>>,
}

impl Shop {
    fn new(samples: &[Sample]) -> Self {
        Self {
            samples: samples.to_vec(),
            details: json!({
                "appID": APP,
                "packagename": PACKAGE,
                "name": "Example",
                "downloadStatus": "Normal",
                "distributionDetail": {"distributionModelName": "Free"},
            }),
            page: 1000,
            intercept: Box::new(|_, _| None),
            token: Mutex::default(),
            devices: Mutex::default(),
        }
    }

    /// Changes the description of the app.
    fn with(mut self, field: &str, value: Value) -> Self {
        self.details[field] = value;
        self
    }

    fn intercept(
        self,
        intercept: impl Fn(&str, &Request) -> Option<Reply> + Send + Sync + 'static,
    ) -> Self {
        Self {
            intercept: Box::new(intercept),
            ..self
        }
    }

    /// Answers every request whose path contains `part` with the same.
    fn answering(self, part: &'static str, reply: Reply) -> Self {
        self.intercept(move |target, _| target.contains(part).then(|| reply.clone()))
    }

    async fn open(self) -> (Server, Uptodown) {
        let server = Server::start(move |number, request| {
            if number >= MAX_REQUESTS {
                // Otherwise, a test of a query that never ends would hang instead of failing.
                return Reply::new(403, "");
            }
            self.serve(request)
        })
        .await;
        let adapter = adapter(&server);
        (server, adapter)
    }

    async fn resolve(self, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let (_server, adapter) = self.open().await;
        adapter.resolve(&package(), query).await
    }

    fn serve(&self, request: &Request) -> Reply {
        let (_, target) = request.line.split_once(' ').unwrap();
        if let Some(reply) = (self.intercept)(target, request) {
            return reply;
        }
        let url = Url::parse("http://localhost").unwrap();
        let url = url.join(target).unwrap();
        let path: Vec<_> = url.path_segments().unwrap().collect();
        if request.header("identificador") != Some("Uptodown_Android")
            || request.header("identificador-version") != Some("745")
        {
            return Reply::new(401, "");
        }
        if path == ["eapi", "auth", "token"] {
            return self.sign_in(&url, request);
        }
        let token = format!("Bearer {}", token(*self.token.lock().unwrap()));
        if request.header("authorization") != Some(&token) {
            return Reply::new(401, "");
        }
        let app = APP.to_string();
        match path[..] {
            ["tracker", "v2", "tracker", "device"] => self.register(request),
            ["eapi", "apps", "byPackagename", package] => {
                // The real one ignores letter case too.
                if package.eq_ignore_ascii_case(PACKAGE) {
                    success(&json!({"appID": APP}))
                } else {
                    failure(404, -29)
                }
            }
            ["eapi", "v3", "apps", id, "device", "0"] if id == app => success(&self.details),
            [
                "eapi",
                "v3",
                "app",
                id,
                "device",
                device,
                "compatible",
                "versions",
            ] if id == app => match self.devices.lock().unwrap().get(device) {
                Some(device) => self.list(device, &url),
                None => failure(404, -75),
            },
            ["eapi", "apps", id, "file", file, "downloadUrl"] if id == app => {
                let number = file.parse::<usize>().unwrap() - 1000;
                success(&json!({"downloadURL": file_url(number), "sha256": sha256(number)}))
            }
            _ => failure(400, -51),
        }
    }

    fn sign_in(&self, url: &Url, request: &Request) -> Reply {
        let form: HashMap<_, _> = form_urlencoded::parse(&request.body).collect();
        let identifier = ("identifier".into(), form["identifier"].clone());
        assert_eq!(url.query_pairs().collect::<Vec<_>>(), [identifier]);
        assert_eq!(form["id_plataforma"], "13");
        if form["hmac"] != signature(&form["unixtime"]) {
            return Reply::new(401, "");
        }
        let mut number = self.token.lock().unwrap();
        *number += 1;
        Reply::new(200, json!({"token": token(*number)}).to_string())
    }

    fn register(&self, request: &Request) -> Reply {
        let form: HashMap<_, _> = form_urlencoded::parse(&request.body).collect();
        let device: Value = serde_json::from_str(&form["device"]).unwrap();
        let id = device["identifier"].as_str().unwrap().to_owned();
        self.devices.lock().unwrap().insert(id, device);
        success(&json!({}))
    }

    fn list(&self, device: &Value, url: &Url) -> Reply {
        let sdk = device["sdk"].as_u64().unwrap();
        let abis = device["supportedABIs"].as_array().unwrap();
        let abis: Vec<_> = abis.iter().map(|abi| abi.as_str().unwrap()).collect();
        let samples = self.samples.iter().enumerate();
        let mut listed: Vec<(usize, &Sample)> = samples
            .filter(|(_, sample)| abis.iter().any(|abi| sample.supports(abi)))
            .collect();
        if listed.is_empty() {
            return failure(404, -41);
        }
        listed = listed
            .into_iter()
            .filter(|(_, sample)| u64::from(sample.min_sdk) <= sdk)
            .filter(|(_, sample)| sdk < 34 || sample.target_sdk >= 24)
            .collect();
        listed.sort_by_key(|(_, sample)| {
            let rank = abis.iter().position(|abi| sample.supports(abi));
            (-sample.code, rank)
        });
        listed.dedup_by_key(|(_, sample)| sample.code);
        if listed.is_empty() {
            return failure(404, -84);
        }
        let query: HashMap<_, _> = url.query_pairs().collect();
        let [limit, offset] =
            ["page[limit]", "page[offset]"].map(|name| query[name].parse::<usize>().unwrap());
        let entries = listed.iter().skip(offset).take(limit.min(self.page));
        let entries: Vec<_> = entries
            .map(|(number, sample)| sample.describe(*number))
            .collect();
        if entries.is_empty() {
            return Reply::new(200, r#"{"success":1}"#);
        }
        success(&json!(entries))
    }
}

/// Answers the first `times` requests whose target contains `part`.
fn at_first(
    part: &'static str,
    times: usize,
    reply: Reply,
) -> impl Fn(&str, &Request) -> Option<Reply> + Send + Sync + 'static {
    let answered = AtomicUsize::new(0);
    move |target, _| {
        let is_first = target.contains(part) && answered.fetch_add(1, Ordering::SeqCst) < times;
        is_first.then(|| reply.clone())
    }
}

/// Builder that ignores the proxy settings of the machine.
fn builder() -> ClientBuilder {
    ClientBuilder::new().no_proxy()
}

fn endpoints(server: &Server) -> Endpoints {
    Endpoints {
        api: server.url("/eapi"),
        tracker: server.url("/tracker"),
    }
}

/// A new value without a cache, so its devices are its own.
fn adapter(server: &Server) -> Uptodown {
    adapter_in(server, None)
}

fn adapter_in(server: &Server, cache_dir: Option<&Path>) -> Uptodown {
    let config = config("");
    let installation = Installation::new(cache_dir.map(Path::to_owned));
    let client = client(&config);
    Uptodown::build(endpoints(server), builder(), &config, &client, installation).unwrap()
}

fn token(number: usize) -> String {
    format!("token-{number}")
}

fn success(data: &Value) -> Reply {
    Reply::new(200, json!({"success": 1, "data": data}).to_string())
}

fn failure(status: u16, code: i64) -> Reply {
    let message = "secret text of the store";
    let body = json!({"success": 0, "errorCode": code, "errorMsg": message});
    Reply::new(status, body.to_string())
}

/// How many requests had this in their target.
fn count(server: &Server, part: &str) -> usize {
    let requests = server.requests();
    requests.iter().filter(|it| it.line.contains(part)).count()
}

/// Codes and ABIs of the variants.
fn variants(result: Result<ResolvedRelease>) -> Vec<(i64, Vec<Abi>)> {
    let variants = result.unwrap().variants.into_iter();
    variants
        .map(|variant| (variant.version_code.unwrap(), variant.abis))
        .collect()
}
