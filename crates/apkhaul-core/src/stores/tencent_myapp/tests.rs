mod api;
mod resolve;
mod website;

use aws_lc_rs::digest::{SHA256, digest};
use serde_json::{Value, json};

use super::TencentMyApp;
use super::api::Api;
use crate::model::PackageId;
use crate::tests::server::{Reply, Server, client, config, part};

const PACKAGE: &str = "org.example.app";
const SHA1: &str = "87ACEC17CD9DCD20A716CC2CF67417B71C8A7016";
const MD5: &str = "781E5E245D69B566979B86E28D23F2C7";

fn package() -> PackageId {
    PACKAGE.parse().unwrap()
}

/// What the store says about an app with this file, with some fields that the adapter doesn't know.
fn record(content: &[u8], url: &str) -> Value {
    json!({
        "app_info": {
            "app_id": "10910",
            "package_name": PACKAGE,
            "author": "Example",
            "status": 0,
            "online_status": 1,
            "security_tags": [{"id": "7", "name": "无风险"}],
        },
        "apk_all_data": {
            "package_name": PACKAGE,
            "version_code": 313,
            "version_name": "2.11.1",
            "min_sdk_version": 24,
            "target_sdk_version": 36,
            "fee_policy": 0,
            "platform": "1026",
            "size_byte": content.len().to_string(),
            "sha256": sha256(content).to_uppercase(),
            "url": url,
        },
        "app_rating_info": {"average_rating": 4.3},
    })
}

fn sha256(content: &[u8]) -> String {
    let digest = digest(&SHA256, content);
    digest
        .as_ref()
        .iter()
        .map(|it| format!("{it:02x}"))
        .collect()
}

/// A successful answer with these records.
fn answer(records: &Value) -> Value {
    json!({
        "ret": 0,
        "err_msg": "",
        "has_next": 0,
        "app_detail_records": records,
        "app_detail_rows": "1",
    })
}

/// What the website says about an app that it offers.
fn offer() -> Value {
    json!({
        "pkg_name": PACKAGE,
        "name": "Example",
        "is_booking": "0",
        "download_url": "http://example.org/secret-of-the-website.apk",
        "apk_size": "1",
        "md_5": MD5,
        "version_name": "2.11.1",
    })
}

/// A successful answer of the website with these apps.
fn page(apps: &Value) -> Value {
    json!({
        "ret": 0,
        "msg": "sucess",
        "data": {
            "components": [{
                "cardId": "yybn_game_basic_info",
                "data": {"name": "", "itemData": apps},
                "errors": [],
                "sourceErrors": [],
            }],
            "errors": [],
            "total": 1,
        },
    })
}

/// A store with one app. The server answers with `reply` instead of the file if there is one.
async fn store(content: Vec<u8>, reply: Option<Reply>) -> (Server, TencentMyApp) {
    store_with(content, reply, |_| {}, offer()).await
}

/// A store with one app, whose record is changed first. `offer` is what the website says about it.
async fn store_with(
    content: Vec<u8>,
    reply: Option<Reply>,
    change: fn(&mut Value),
    offer: Value,
) -> (Server, TencentMyApp) {
    let server = Server::start(move |_, request| {
        if request.line == "POST /website" {
            return Reply::new(200, page(&json!([offer])).to_string());
        }
        if request.line == "POST /wechat-apkinfo" {
            let url = format!("http://{}/app.apk", request.header("host").unwrap());
            let mut record = record(&content, &url);
            change(&mut record);
            return Reply::new(200, answer(&json!({ PACKAGE: record })).to_string());
        }
        match &reply {
            Some(reply) => reply.clone(),
            None if request.header("range").is_some() => part(&content, request),
            None => Reply::new(200, content.clone()),
        }
    })
    .await;
    let adapter = adapter(&server);
    (server, adapter)
}

/// The server has no TLS, so the URLs of the files stay as they are.
fn adapter(server: &Server) -> TencentMyApp {
    let client = client(&config(""));
    TencentMyApp {
        api: Api::at(
            client,
            server.url("/wechat-apkinfo"),
            server.url("/website"),
            Ok,
        ),
    }
}
