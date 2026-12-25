mod delivery;
mod device;
mod log;
mod login;
mod proto;
mod resolve;

use std::time::Duration;

use reqwest::ClientBuilder;
use url::Url;

use super::proto::{
    AndroidAppDeliveryData, AndroidCheckinResponse, AppDetails, Availability, BuyResponse,
    DeliveryResponse, DetailsResponse, DocumentDetails, Item, Offer, Payload, Record,
    ResponseWrapper, ServerCommands, TocResponse, UploadDeviceConfigResponse,
};
use super::{GOOGLE_PLAY, GooglePlay};
use crate::Result;
use crate::config::Config;
use crate::http::{HttpClient, RetryPolicy};
use crate::model::{ResolveQuery, ResolvedRelease};
use crate::store::Store;
use crate::tests::server::{Reply, Request, Server, config};
use crate::tests::zip::Zip;

const APP: &str = "org.example.app";
/// Part of every secret in these tests, whether the user or the store provides it.
const SECRET: &str = "hunter2";
const AAS: &str = "email = 'me@example.com'\naas_token = 'aas_et/hunter2'";
const AUTH: &str = "auth_token = 'ya29.hunter2-own'";

fn builder() -> ClientBuilder {
    ClientBuilder::new().no_proxy()
}

/// Configuration with these lines in the table of the store.
fn options(lines: &str) -> Config {
    config(&format!("[stores.google-play]\n{lines}"))
}

fn store(server: &Server, lines: &str) -> GooglePlay {
    build(&server.url("/"), &options(lines)).unwrap()
}

fn build(endpoint: &Url, config: &Config) -> Result<GooglePlay> {
    let retry = RetryPolicy {
        base_delay: Duration::from_millis(1),
        ..RetryPolicy::default()
    };
    let client = HttpClient::build(builder(), config, GOOGLE_PLAY, retry)?;
    GooglePlay::build(endpoint.clone(), builder, config, client)
}

async fn resolve_with(store: &GooglePlay, query: &ResolveQuery) -> Result<ResolvedRelease> {
    store.resolve(&APP.parse().unwrap(), query).await
}

async fn resolve(store: &GooglePlay) -> Result<ResolvedRelease> {
    resolve_with(store, &ResolveQuery::default()).await
}

/// Resolves a query with a store that answers one call in another way than usual.
async fn resolve_if(
    call: &'static str,
    reply: impl Into<Option<Reply>>,
    lines: &str,
    query: &ResolveQuery,
) -> Result<ResolvedRelease> {
    let reply = reply.into();
    let server = google(move |_, request| {
        let is_call = path(request) == call;
        reply.clone().filter(|_| is_call)
    })
    .await;
    resolve_with(&store(&server, lines), query).await
}

/// Path without the query.
fn path(request: &Request) -> &str {
    let target = request.line.split(' ').nth(1).unwrap();
    target.split('?').next().unwrap()
}

/// Paths of the requests so far.
fn paths(server: &Server) -> Vec<String> {
    let requests = server.requests();
    requests.iter().map(|it| path(it).to_owned()).collect()
}

/// The fields of a form or a query.
fn fields(text: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(text).into_owned().collect()
}

/// Request to this path with the number, counted from 0.
fn request_to(server: &Server, wanted: &str, number: usize) -> Request {
    let requests = server.requests();
    let mut matching = requests.into_iter().filter(|it| path(it) == wanted);
    matching.nth(number).unwrap()
}

fn protobuf(message: &impl Record) -> Reply {
    Reply::new(200, message.encode()).with("content-type", "application/protobuf")
}

fn payload(payload: Payload) -> Reply {
    protobuf(&ResponseWrapper {
        payload: Some(payload),
        ..ResponseWrapper::default()
    })
}

/// The answer to a request that the store refuses with a message.
fn refusal(status: u16, message: &str) -> Reply {
    let answer = ResponseWrapper {
        commands: Some(ServerCommands {
            display_error_message: Some(message.to_owned()),
        }),
        ..ResponseWrapper::default()
    };
    Reply::new(status, answer.encode()).with("content-type", "application/protobuf")
}

fn page(status: u16) -> Reply {
    Reply::new(status, "<html>hunter2</html>").with("content-type", "text/html; charset=utf-8")
}

fn checkin() -> AndroidCheckinResponse {
    AndroidCheckinResponse {
        android_id: Some(0xf123_4567_89ab_cdef),
        device_checkin_consistency_token: Some("consistency-hunter2".into()),
    }
}

fn configured(token: Option<&str>) -> Reply {
    payload(Payload {
        upload_device_config_response: Some(UploadDeviceConfigResponse {
            upload_device_config_token: token.map(str::to_owned),
        }),
        ..Payload::default()
    })
}

fn toc(toc: TocResponse) -> Reply {
    payload(Payload {
        toc_response: Some(toc),
        ..Payload::default()
    })
}

fn accepted() -> TocResponse {
    TocResponse {
        cookie: Some("cookie-hunter2".into()),
        ..TocResponse::default()
    }
}

fn item() -> Item {
    Item {
        offer: vec![Offer {
            micros: Some(0),
            offer_type: Some(1),
            ..Offer::default()
        }],
        availability: Some(Availability {
            restriction: Some(1),
        }),
        details: Some(DocumentDetails {
            app_details: Some(AppDetails {
                version_code: Some(42),
                version_string: Some("4.2".into()),
                package_name: Some(APP.into()),
            }),
        }),
    }
}

fn details(item: Item) -> Reply {
    payload(Payload {
        details_response: Some(DetailsResponse { item: Some(item) }),
        ..Payload::default()
    })
}

fn bought(token: Option<&str>) -> Reply {
    payload(Payload {
        buy_response: Some(BuyResponse {
            encoded_delivery_token: token.map(str::to_owned),
        }),
        ..Payload::default()
    })
}

fn delivery(status: Option<i32>, data: Option<AndroidAppDeliveryData>) -> Reply {
    payload(Payload {
        delivery_response: Some(DeliveryResponse {
            status,
            app_delivery_data: data,
        }),
        ..Payload::default()
    })
}

/// URL of a file on the server that got the request.
fn file(request: &Request, name: &str) -> Option<String> {
    let host = request.header("host").unwrap();
    Some(format!("http://{host}/files/{name}?token=hunter2"))
}

/// SHA-1 of 20 bytes `fb`, as the store writes it.
fn sha1() -> Option<String> {
    Some("-_v7-_v7-_v7-_v7-_v7-_v7-_s".into())
}

fn base(request: &Request) -> AndroidAppDeliveryData {
    AndroidAppDeliveryData {
        download_url: file(request, "base.apk"),
        sha1: sha1(),
        ..AndroidAppDeliveryData::default()
    }
}

fn apk(libraries: &[&str]) -> Vec<u8> {
    let apk = Zip::new().stored("AndroidManifest.xml", "");
    let add = |apk: Zip, abi: &&str| apk.stored(format!("lib/{abi}/liba.so"), "");
    libraries.iter().fold(apk, add).build()
}

/// The part of a file that a request asks for, which is always the end of a small one.
fn end_of(content: &[u8]) -> Reply {
    let len = content.len();
    Reply::new(206, content).with("content-range", format!("bytes 0-{}/{len}", len - 1))
}

/// Starts a server that plays the store. `answer` can replace any of its answers.
async fn google(
    answer: impl Fn(usize, &Request) -> Option<Reply> + Send + Sync + 'static,
) -> Server {
    Server::start(move |number, request| {
        answer(number, request).unwrap_or_else(|| match path(request) {
            "/checkin" => protobuf(&checkin()),
            "/auth" => Reply::new(200, "SID=x\nAuth=ya29.hunter2\nExpiry=0\n")
                .with("content-type", "text/plain; charset=utf-8"),
            "/fdfe/uploadDeviceConfig" => configured(Some("config-hunter2")),
            "/fdfe/toc" => toc(accepted()),
            "/fdfe/acceptTos" => payload(Payload::default()),
            "/fdfe/details" => details(item()),
            "/fdfe/purchase" => bought(Some("delivery-hunter2")),
            "/fdfe/delivery" => delivery(Some(1), Some(base(request))),
            "/files/base.apk" => end_of(&apk(&[])),
            other => panic!("unexpected request to {other}"),
        })
    })
    .await
}
