mod api;
mod phone;
mod resolve;
mod xml;

use std::collections::HashMap;
use std::ops::RangeInclusive;

use super::GalaxyStore;
use crate::model::{Abi, PackageId, ResolveQuery};
use crate::tests::server::{Reply, Request, Server, client, config, part};
use crate::tests::zip::Zip;

const PACKAGE: &str = "org.example.app";
const NO_MATCH: &str = "Couldn't find your app which matches requested conditions. Please check \
                        distributed conditions of your app like device, country, mcc, mnc, csc, \
                        api level";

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

/// The elements of an answer with a build, in the order of the store.
fn offer(name: &str, code: &str, size: &str, url: &str) -> Vec<(&'static str, String)> {
    vec![
        ("appId", PACKAGE.into()),
        ("resultCode", "1".into()),
        ("resultMsg", "Download URI Available".into()),
        ("downloadURI", format!("<![CDATA[{url}]]>")),
        ("contentSize", size.into()),
        ("versionCode", code.into()),
        ("versionName", name.into()),
        ("productId", "000000000001".into()),
        ("productName", "<![CDATA[Example & more]]>".into()),
        ("signature", "50-1061-264".into()),
        ("timeInfo", "261225194410".into()),
        ("cacheInfo", String::new()),
        ("serverType", "PRD".into()),
    ]
}

/// The elements of an answer that refuses with a code and a message.
fn refusal(code: &str, message: &str) -> Vec<(&'static str, String)> {
    let mut elements = offer("", "", "0", "");
    elements[1].1 = code.into();
    elements[2].1 = message.into();
    elements
}

fn answer(elements: &[(&str, String)]) -> String {
    let lines = elements
        .iter()
        .map(|(name, text)| format!("<{name}>{text}</{name}>\n"));
    format!("<result>\n{}</result>\n", lines.collect::<String>())
}

/// A build in the store.
#[derive(Clone)]
struct Sample {
    name: &'static str,
    code: i64,
    /// Values of `abiType` that it is offered for.
    widths: &'static [&'static str],
    sdks: RangeInclusive<u32>,
    content: Vec<u8>,
    has_ranges: bool,
}

/// An APK with code for these ABIs.
fn apk(name: &'static str, code: i64, widths: &'static [&'static str], abis: &[Abi]) -> Sample {
    let manifest = Zip::new().stored("AndroidManifest.xml", "");
    let zip = abis.iter().fold(manifest, |zip, abi| {
        zip.stored(format!("lib/{abi}/libapp.so"), "")
    });
    Sample {
        name,
        code,
        widths,
        sdks: 0..=37,
        content: zip.build(),
        has_ranges: true,
    }
}

impl Sample {
    fn sdks(self, sdks: RangeInclusive<u32>) -> Self {
        Self { sdks, ..self }
    }
}

/// A server that selects builds the way the store does.
async fn server(samples: &[Sample]) -> Server {
    let samples = samples.to_vec();
    Server::start(move |_, request| {
        let target = request.line.strip_prefix("GET ").unwrap();
        if let Some(number) = target.strip_prefix("/files/") {
            let sample = &samples[number.parse::<usize>().unwrap()];
            return if sample.has_ranges {
                part(&sample.content, request)
            } else {
                Reply::new(200, sample.content.clone())
            };
        }
        let query = query(request);
        let sdk = query["sdkVer"].parse().unwrap();
        let mut offered = samples.iter().enumerate().filter(|(_, sample)| {
            sample.sdks.contains(&sdk) && sample.widths.contains(&&*query["abiType"])
        });
        let elements = match offered.next() {
            Some((number, sample)) => {
                let host = request.header("host").unwrap();
                let url = format!("http://{host}/files/{number}");
                let size = sample.content.len().to_string();
                offer(sample.name, &sample.code.to_string(), &size, &url)
            }
            None => refusal("0", NO_MATCH),
        };
        Reply::new(200, answer(&elements))
    })
    .await
}

/// The adapter with these options, for a server that doesn't speak TLS.
fn adapter(server: &Server, options: &str) -> GalaxyStore {
    let config = config(&format!("[stores.galaxy-store]\n{options}"));
    let mut store = GalaxyStore::new(&config, client(&config)).unwrap();
    store.api.url = server.url("/stub").into();
    store.api.secure = Ok;
    store
}

fn query(request: &Request) -> HashMap<String, String> {
    let (_, query) = request.line.split_once('?').unwrap();
    let query = url::form_urlencoded::parse(query.as_bytes());
    query.into_owned().collect()
}

/// API level and `abiType` of the requests to the store.
fn asked(server: &Server) -> Vec<(String, String)> {
    let requests = server.requests();
    let requests = requests.iter().filter(|it| it.line.contains('?'));
    requests
        .map(|request| {
            let query = query(request);
            (query["sdkVer"].clone(), query["abiType"].clone())
        })
        .collect()
}
