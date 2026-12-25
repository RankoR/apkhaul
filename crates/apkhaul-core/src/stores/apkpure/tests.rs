mod api;
mod resolve;
mod versions;

use std::sync::Arc;

use super::ApkPure;
use super::api::Api;
use crate::model::{Abi, PackageId, ResolveQuery, VersionQuery};
use crate::tests::protobuf::{Fields, bytes};
use crate::tests::server::{Reply, Request, Server, client, config, part};
use crate::tests::zip::Zip;

const PACKAGE: &str = "org.example.app";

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

fn version_name(name: &str) -> VersionQuery {
    VersionQuery::VersionName(name.into())
}

/// Description of a file, with some fields that the adapter doesn't know.
fn file(kind: &str, sha1: &str, size: u64, url: &str) -> Fields {
    Fields::default()
        .bytes(1, "2026-12-27T17:08:40+00:00")
        .bytes(3, sha1)
        .number(4, size)
        .number(5, 1)
        .bytes(8, kind)
        .bytes(9, url)
}

/// Description of a build.
fn app(name: &str, code: &str, file: &Fields) -> Fields {
    Fields::default()
        .bytes(1, "Example")
        .bytes(4, PACKAGE)
        .bytes(5, code)
        .bytes(6, name)
        .fixed64(8, 4.7)
        .number(16, 41)
        .bytes(24, file.encode())
        .bytes(36, "2026-12-22T21:29:12+00:00")
}

fn card(app: &Fields) -> Vec<u8> {
    let data = bytes(3, bytes(2, app.encode()));
    bytes(2, [bytes(1, "version_list"), data].concat())
}

/// A successful answer with these cards.
fn answer(cards: &[Vec<u8>]) -> Vec<u8> {
    let page = [bytes(1, [0x10, 1]), cards.concat()].concat();
    let status = [bytes(2, "INVALID_COMMAND"), bytes(3, "SUCCESS")].concat();
    [bytes(1, bytes(7, page)), bytes(2, status)].concat()
}

/// A build in the store.
#[derive(Clone)]
struct Sample {
    name: &'static str,
    code: i64,
    kind: &'static str,
    abis: Vec<Abi>,
    min_sdk: u32,
    content: Vec<u8>,
    /// What the server answers instead of the requested part of the file.
    reply: Option<Reply>,
    /// Changes the description of the file.
    edit: fn(Fields) -> Fields,
}

/// An APK with code for these ABIs.
fn apk(name: &'static str, code: i64, abis: &[Abi]) -> Sample {
    let manifest = Zip::new().stored("AndroidManifest.xml", "");
    let zip = abis.iter().fold(manifest, |zip, abi| {
        zip.stored(format!("lib/{abi}/libapp.so"), "")
    });
    Sample {
        name,
        code,
        kind: "APK",
        abis: abis.to_vec(),
        min_sdk: 21,
        content: zip.build(),
        reply: None,
        edit: |file| file,
    }
}

impl Sample {
    fn xapk(self, content: &Zip) -> Self {
        Self {
            kind: "XAPK",
            content: content.build(),
            ..self
        }
    }

    fn min_sdk(self, min_sdk: u32) -> Self {
        Self { min_sdk, ..self }
    }

    fn replies(self, reply: Reply) -> Self {
        Self {
            reply: Some(reply),
            ..self
        }
    }

    /// The server ignores the range and sends the whole file.
    fn without_ranges(self) -> Self {
        let reply = Reply::new(200, self.content.clone());
        self.replies(reply)
    }

    fn edited(self, edit: fn(Fields) -> Fields) -> Self {
        Self { edit, ..self }
    }

    /// Whether the store lists the build for a device with this main ABI.
    fn runs_on(&self, device: &str) -> bool {
        let family: &[Abi] = match device {
            "x86_64" => &[Abi::X86_64, Abi::X86],
            "x86" => &[Abi::X86],
            "armeabi-v7a" => &[Abi::ArmeabiV7a, Abi::Armeabi],
            "armeabi" => &[Abi::Armeabi],
            "mips64" => &[Abi::Mips64, Abi::Mips],
            "mips" => &[Abi::Mips],
            // Also for what the store doesn't know
            _ => &[Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::Armeabi],
        };
        self.abis.is_empty() || self.abis.iter().any(|abi| family.contains(abi))
    }
}

/// A server that selects builds the way the store does.
async fn store(samples: &[Sample]) -> (Server, ApkPure) {
    let samples: Arc<[Sample]> = samples.into();
    let server = Server::start(move |_, request| {
        let target = request.line.strip_prefix("GET ").unwrap();
        match target.strip_prefix("/files/") {
            Some(number) => {
                let sample = &samples[number.parse::<usize>().unwrap()];
                let reply = sample.reply.clone();
                reply.unwrap_or_else(|| part(&sample.content, request))
            }
            None => Reply::new(200, list(&samples, request)),
        }
    })
    .await;
    let adapter = adapter(&server);
    (server, adapter)
}

fn adapter(server: &Server) -> ApkPure {
    ApkPure {
        api: Api::at(client(&config("")), server.url("/app_version")),
    }
}

fn list(samples: &[Sample], request: &Request) -> Vec<u8> {
    let sdk: u32 = request.header("x-sv").unwrap().parse().unwrap();
    let device = request.header("x-abis").unwrap();
    let host = request.header("host").unwrap();
    let mut listed: Vec<_> = samples
        .iter()
        .enumerate()
        .filter(|(_, sample)| sample.min_sdk <= sdk && sample.runs_on(device))
        .collect();
    listed.sort_by_key(|(_, sample)| -sample.code);
    let cards = listed.iter().map(|(number, sample)| {
        // The real URLs differ from answer to answer too.
        let url = format!("http://{host}/files/{number}#{device}");
        let size = sample.content.len() as u64;
        let file = file(sample.kind, &sha1(*number), size, &url);
        card(&app(
            sample.name,
            &sample.code.to_string(),
            &(sample.edit)(file),
        ))
    });
    answer(&cards.collect::<Vec<_>>())
}

/// SHA-1 that the store names for the file with this number.
fn sha1(number: usize) -> String {
    format!("{:040x}", number + 1)
}

/// Numbers of the files that were looked into.
fn inspected(server: &Server) -> Vec<usize> {
    let requests = server.requests();
    let files = requests
        .iter()
        .filter_map(|request| request.line.strip_prefix("GET /files/"));
    files.map(|number| number.parse().unwrap()).collect()
}
