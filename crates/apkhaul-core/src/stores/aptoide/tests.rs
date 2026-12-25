mod api;
mod resolve;
mod versions;

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use serde_json::{Value, json};

use super::Aptoide;
use super::api::Api;
use crate::model::{Abi, PackageId, ResolveQuery, VersionQuery};
use crate::tests::server::{Reply, Request, Server, client, config, part};
use crate::tests::zip::Zip;

const PACKAGE: &str = "org.example.app";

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

fn name(name: &str) -> VersionQuery {
    VersionQuery::VersionName(name.into())
}

fn pinned(version: VersionQuery, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery { version, ..query }
}

/// An upload in the store.
#[derive(Clone)]
struct Sample {
    id: u64,
    name: &'static str,
    code: i64,
    rank: &'static str,
    min_sdk: u32,
    /// ABIs that the base APK has libraries for.
    libraries: Vec<&'static str>,
    /// ABIs that the store names for the base APK.
    cpus: Vec<&'static str>,
    /// ABIs of the splits that the store can choose from.
    splits: Vec<Abi>,
    /// Densities of the splits with images, if there are any splits.
    densities: Vec<u32>,
    /// ABIs that the store selects the upload for, if they don't follow from the rest.
    selected_for: Option<Vec<Abi>>,
    modules: Value,
    excluded_country: Option<&'static str>,
    has_ranges: bool,
    /// Changes the description of the upload, in the list too.
    edit: fn(&mut Value),
}

/// A trusted APK with code for these ABIs, which the store knows. The ID is the `versionCode`.
fn apk(name: &'static str, code: i64, abis: &[Abi]) -> Sample {
    let names: Vec<_> = abis.iter().map(|abi| abi.as_str()).collect();
    let cpus = names.iter().map(|name| match *name {
        "x86_64" => "x86-64",
        name => name,
    });
    Sample {
        id: code.unsigned_abs(),
        name,
        code,
        rank: "TRUSTED",
        min_sdk: 21,
        cpus: cpus.collect(),
        libraries: names,
        splits: Vec::new(),
        densities: vec![240, 320, 480],
        selected_for: None,
        modules: json!([]),
        excluded_country: None,
        has_ranges: true,
        edit: |_| {},
    }
}

/// A package with a split for each of the ABIs. The store names no ABIs for its base APK.
fn bundle(name: &'static str, code: i64, abis: &[Abi]) -> Sample {
    Sample {
        splits: abis.to_vec(),
        ..apk(name, code, &[])
    }
}

impl Sample {
    fn id(self, id: u64) -> Self {
        Self { id, ..self }
    }

    fn rank(self, rank: &'static str) -> Self {
        Self { rank, ..self }
    }

    fn min_sdk(self, min_sdk: u32) -> Self {
        Self { min_sdk, ..self }
    }

    fn cpus(self, cpus: &[&'static str]) -> Self {
        let cpus = cpus.to_vec();
        Self { cpus, ..self }
    }

    fn selected_for(self, abis: &[Abi]) -> Self {
        let selected_for = Some(abis.to_vec());
        Self {
            selected_for,
            ..self
        }
    }

    fn densities(self, densities: &[u32]) -> Self {
        let densities = densities.to_vec();
        Self { densities, ..self }
    }

    fn modules(self, modules: Value) -> Self {
        Self { modules, ..self }
    }

    fn without_ranges(self) -> Self {
        Self {
            has_ranges: false,
            ..self
        }
    }

    fn edited(self, edit: fn(&mut Value)) -> Self {
        Self { edit, ..self }
    }

    /// Whether the store offers the upload to a device.
    fn is_for(&self, device: &Device) -> bool {
        let abis = self.selected_for.clone().unwrap_or_else(|| {
            let cpus = self.cpus.iter();
            let cpus = cpus.filter_map(|cpu| cpu.replace("x86-64", "x86_64").parse().ok());
            cpus.chain(self.splits.iter().copied()).collect()
        });
        let runs = |abi: &str| abis.is_empty() || abis.iter().any(|it| it.as_str() == abi);
        let has_images = |density| self.splits.is_empty() || self.densities.contains(&density);
        device.sdk.is_none_or(|sdk| self.min_sdk <= sdk)
            && device.abi.as_deref().is_none_or(runs)
            && device.density.is_none_or(has_images)
    }

    fn describe(&self, host: &str, device: &Device) -> Value {
        let mut app = json!({
            "id": self.id,
            "name": "Example",
            "package": PACKAGE,
            "store": {"id": 1, "name": "somebody"},
            "file": {
                "vername": self.name,
                "vercode": self.code,
                "md5sum": md5(self.id, 0),
                "filesize": 1000,
                "signature": {"sha1": "NO_SIGNATURE", "owner": "NO_OWNER"},
                "path": format!("http://{host}/files/{}", self.id),
                "hardware": {"sdk": self.min_sdk, "cpus": self.cpus},
                "malware": {"rank": self.rank},
            },
            "aab": null,
            "obb": null,
            "pay": null,
        });
        if !self.splits.is_empty() {
            let has = |abi: &&Abi| device.abi.as_deref() == Some(abi.as_str());
            let abi = self.splits.iter().find(has).unwrap_or(&self.splits[0]);
            let split = |number, name: String, kind| {
                json!({
                    "name": name,
                    "type": kind,
                    "md5sum": md5(self.id, number),
                    "filesize": 100 + number,
                    "path": format!("http://{host}/split/{}/{number}", self.id),
                })
            };
            let config = format!("config.{}", abi.as_str().replace('-', "_"));
            let mut splits = vec![split(1 + *abi as u64, config, "ABI")];
            let density = match device.density {
                None => self.densities.first(),
                Some(density) => self.densities.iter().find(|it| **it == density),
            };
            if let Some(&density) = density {
                let name = match density {
                    240 => "config.hdpi",
                    320 => "config.xhdpi",
                    480 => "config.xxhdpi",
                    density => panic!("{density} dpi"),
                };
                splits.push(split(density.into(), name.into(), "DENSITY"));
            }
            app["aab"] = json!({
                "required_split_types": ["ABI", "DENSITY"],
                "splits": splits,
            });
        }
        (self.edit)(&mut app);
        app
    }

    fn content(&self) -> Vec<u8> {
        let manifest = Zip::new().stored("AndroidManifest.xml", "");
        let libraries = self.libraries.iter();
        let zip = libraries.fold(manifest, |zip, abi| {
            zip.stored(format!("lib/{abi}/libapp.so"), "")
        });
        zip.build()
    }
}

/// MD5 that the store names for a file of an upload.
fn md5(id: u64, number: u64) -> String {
    format!("{id:016x}{number:016x}")
}

/// What a request says about the device.
#[derive(Debug, Default)]
struct Device {
    abi: Option<String>,
    sdk: Option<u32>,
    density: Option<u32>,
}

/// Parameters of a request.
fn parameters(request: &Request) -> HashMap<String, String> {
    let target = request.line.strip_prefix("GET ").unwrap();
    let url = url::Url::parse("http://localhost").unwrap();
    url.join(target)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

impl Device {
    fn from_request(parameters: &HashMap<String, String>) -> Self {
        let Some(device) = parameters.get("q") else {
            return Self::default();
        };
        let device = BASE64_STANDARD_NO_PAD.decode(device).unwrap();
        let device: HashMap<_, _> = url::form_urlencoded::parse(&device).into_owned().collect();
        Self {
            abi: device.get("myCPU").cloned(),
            sdk: device.get("maxSdk").map(|sdk| sdk.parse().unwrap()),
            density: device.get("myDensity").map(|it| it.parse().unwrap()),
        }
    }
}

/// A successful answer.
fn success(key: &str, content: Value) -> Reply {
    let answer = json!({"info": {"status": "OK", "time": {"seconds": 0.05}}, key: content});
    Reply::new(200, answer.to_string()).with("content-type", "application/json")
}

fn refusal(status: u16, code: &str) -> Reply {
    let errors = json!([{"code": code, "description": "secret", "details": {}}]);
    let answer = json!({"info": {"status": "FAIL"}, "errors": errors});
    Reply::new(status, answer.to_string()).with("content-type", "application/json")
}

/// Answers the way the store does.
fn answer(samples: &[Sample], request: &Request) -> Reply {
    let parameters = parameters(request);
    let device = Device::from_request(&parameters);
    let host = request.header("host").unwrap();
    let path = request.line.strip_prefix("GET /").unwrap();
    let path = path.split('?').next().unwrap();
    if let Some(id) = path.strip_prefix("files/") {
        let sample = samples.iter().find(|it| it.id.to_string() == id).unwrap();
        return if sample.has_ranges {
            part(&sample.content(), request)
        } else {
            Reply::new(200, sample.content())
        };
    }
    assert_eq!(parameters["aab"], "1", "{path}");
    let country = parameters.get("country").map(String::as_str);
    let is_excluded = |it: &&Sample| country.is_some() && it.excluded_country == country;
    let mut offered: Vec<_> = samples.iter().filter(|it| it.is_for(&device)).collect();
    // Stable, so the test decides the order of equal ones.
    offered.sort_by_key(|it| (it.rank != "TRUSTED", it.rank != "UNKNOWN", -it.code));
    match path {
        "api/app/getMeta" => {
            let code = parameters.get("vercode");
            if code.is_some_and(|code| code.parse::<u32>().is_err() || code.parse::<i32>().is_err())
            {
                return refusal(400, "API-1");
            }
            let found = match (parameters.get("app_id"), code) {
                // This doesn't look at the device.
                (Some(id), _) => samples.iter().find(|it| it.id.to_string() == *id),
                (None, Some(code)) => offered.into_iter().find(|it| it.code.to_string() == *code),
                (None, None) => offered.into_iter().next(),
            };
            match found {
                Some(sample) if is_excluded(&sample) => refusal(403, "APP-10"),
                Some(sample) => success("data", sample.describe(host, &device)),
                None => refusal(404, "APP-1"),
            }
        }
        "api/listAppVersions" => {
            let limit: usize = parameters["limit"].parse().unwrap();
            let offset: usize = parameters["offset"].parse().unwrap();
            let mut listed: Vec<&Sample> = Vec::new();
            offered.retain(|it| !is_excluded(it));
            for sample in offered.into_iter().take(offset + limit.min(50)) {
                if listed.iter().all(|it| it.name != sample.name) {
                    listed.push(sample);
                }
            }
            let listed = listed.into_iter().skip(offset);
            let listed: Vec<_> = listed.map(|it| it.describe(host, &device)).collect();
            success("list", listed.into())
        }
        "api/app/getDynamicSplits" => {
            let base = &parameters["apk_md5sum"];
            let sample = samples.iter().find(|it| md5(it.id, 0) == *base);
            success("list", sample.unwrap().modules.clone())
        }
        path => panic!("unknown path {path}"),
    }
}

async fn store(samples: &[Sample]) -> (Server, Aptoide) {
    let samples: Arc<[Sample]> = samples.into();
    let server = Server::start(move |_, request| answer(&samples, request)).await;
    let adapter = adapter(&server);
    (server, adapter)
}

fn adapter(server: &Server) -> Aptoide {
    Aptoide {
        api: Api::at(client(&config("")), server.url("/api/")),
    }
}

/// Number of requests whose path contains this.
fn count(server: &Server, path: &str) -> usize {
    let requests = server.requests();
    requests.iter().filter(|it| it.line.contains(path)).count()
}
