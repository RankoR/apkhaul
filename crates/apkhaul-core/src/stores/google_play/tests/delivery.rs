use super::super::proto::{AppFileMetadata, DexMetadata, SplitDeliveryData};
use super::*;
use crate::Error;
use crate::tests::protobuf::bytes;

const DELIVERY: [&str; 3] = ["/fdfe/details", "/fdfe/purchase", "/fdfe/delivery"];

/// The error if one call is answered with `reply`. It must not repeat anything secret.
async fn error_of(call: &'static str, reply: Reply) -> Error {
    let error = resolve_if(call, reply, AAS, &ResolveQuery::default())
        .await
        .expect_err(call);
    let json = serde_json::to_string(&error).unwrap();
    assert!(
        !format!("{error:?} {error} {json}").contains(SECRET),
        "{error:?}"
    );
    error
}

async fn assert_error(call: &'static str, reply: Reply, kind: &str) {
    let error = error_of(call, reply).await;
    assert_eq!(error.kind(), kind, "{call}: {error:?}");
}

/// The error if the store delivers this.
async fn delivery_error(
    data: impl Fn(&Request) -> AndroidAppDeliveryData + Send + Sync + 'static,
) -> Error {
    let server = google(move |_, request| {
        (path(request) == "/fdfe/delivery").then(|| delivery(Some(1), Some(data(request))))
    })
    .await;
    let lines = format!("{AAS}\ninclude_dex_metadata = true");
    let error = resolve(&store(&server, &lines)).await.unwrap_err();
    assert!(!format!("{error:?} {error}").contains(SECRET), "{error:?}");
    error
}

#[tokio::test]
async fn refusals_of_the_store_are_told_apart() {
    for (call, reply, kind) in [
        (DELIVERY[0], refusal(404, "hunter2"), "not_found"),
        (DELIVERY[0], refusal(403, "hunter2"), "unsupported"),
        (DELIVERY[1], refusal(404, "hunter2"), "version_not_found"),
        (DELIVERY[1], refusal(403, "hunter2"), "unsupported"),
        (DELIVERY[2], refusal(404, "hunter2"), "version_not_found"),
        (DELIVERY[2], refusal(403, "hunter2"), "unsupported"),
    ] {
        assert_error(call, reply, kind).await;
    }
}

#[tokio::test]
async fn blocks_limits_and_auth_failures_never_look_like_not_found() {
    for call in DELIVERY {
        for (reply, kind) in [
            (page(200), "blocked_by_anti_bot"),
            (page(403), "blocked_by_anti_bot"),
            // Such a page means that the address is wrong.
            (page(404), "http"),
            (Reply::new(404, "hunter2"), "http"),
            (Reply::new(403, "hunter2"), "http"),
            (refusal(401, "hunter2"), "auth_required"),
            (Reply::new(401, "hunter2"), "auth_required"),
            (Reply::new(429, "hunter2"), "rate_limited"),
            (refusal(400, "hunter2"), "http"),
            (Reply::new(500, "hunter2"), "http"),
        ] {
            assert_error(call, reply, kind).await;
        }
    }
}

#[tokio::test]
async fn malformed_answers_are_parse_errors() {
    for (call, complete) in [
        (DELIVERY[0], details(item())),
        (DELIVERY[1], bought(Some("hunter2"))),
        (
            DELIVERY[2],
            delivery(Some(1), Some(AndroidAppDeliveryData::default())),
        ),
    ] {
        let len = complete.body().len();
        let cut = complete.body()[..len - 1].to_vec();
        let deep = [vec![0x1b; 500_000], vec![0x1c; 500_000]].concat();
        for body in [
            cut,
            b"hunter2".to_vec(),
            deep,
            Vec::new(),
            ResponseWrapper::default().encode(),
        ] {
            let reply = Reply::new(200, body).with("content-type", "application/protobuf");
            assert_error(call, reply, "parse").await;
        }
        assert_error(call, payload(Payload::default()), "parse").await;
    }
    assert_error(DELIVERY[2], delivery(Some(1), None), "parse").await;
}

#[tokio::test]
async fn groups_in_answers_are_skipped() {
    // The two that `GooglePlay.proto` has next to needed fields: `BuyResponse.CheckoutInfo` and
    // `Availability.PerDeviceAvailabilityRestriction`.
    let checkout = [&[0x13, 0x18, 0x01, 0x14][..], &bytes(55, "token")].concat();
    let availability = [0x4b, 0x50, 0x02, 0x4c, 0x28, 0x01];
    let offer = [0x08, 0x00];
    let app = [&[0x18, 42][..], &bytes(14, APP)].concat();
    let item = [
        bytes(8, offer),
        bytes(9, availability),
        bytes(13, bytes(1, app)),
    ]
    .concat();
    for (call, body) in [
        (DELIVERY[0], bytes(1, bytes(2, bytes(4, item)))),
        (DELIVERY[1], bytes(1, bytes(4, checkout))),
    ] {
        let reply = Reply::new(200, body).with("content-type", "application/protobuf");
        let query = ResolveQuery::default();
        resolve_if(call, reply, AAS, &query).await.unwrap();
    }
}

#[tokio::test]
async fn too_long_answer_is_an_error() {
    for call in DELIVERY {
        let reply = Reply::without_length(200, vec![0; (2 << 20) + 1]);
        assert_error(call, reply, "http").await;
    }
}

#[tokio::test]
async fn message_of_the_store_is_passed_on_in_short() {
    for call in DELIVERY {
        let error = error_of(call, refusal(200, " Try\nagain \u{1b}[31m later ")).await;
        assert!(
            matches!(
                error,
                Error::Http {
                    status: Some(200),
                    ..
                }
            ),
            "{error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains(r"Try\nagain \u{1b}[31m later"),
            "{message}"
        );

        let long = "ä".repeat(10_000);
        let message = error_of(call, refusal(200, &long)).await.to_string();
        assert_eq!(message.matches('ä').count(), 200);

        assert_error(call, refusal(200, " \n"), "parse").await;
    }
}

#[tokio::test]
async fn message_about_a_purchase_counts_if_there_is_no_token() {
    let answer = ResponseWrapper {
        payload: Some(Payload {
            buy_response: Some(BuyResponse::default()),
            ..Payload::default()
        }),
        commands: Some(ServerCommands {
            display_error_message: Some("Try later".into()),
        }),
    };

    let error = error_of(DELIVERY[1], protobuf(&answer)).await;

    assert!(error.to_string().contains("Try later"), "{error}");
}

#[tokio::test]
async fn incomplete_details_are_parse_errors() {
    let with = |change: fn(&mut AppDetails)| {
        let mut item = item();
        let details = item.details.as_mut().unwrap();
        change(details.app_details.as_mut().unwrap());
        item
    };
    for item in [
        Item {
            details: None,
            ..item()
        },
        Item {
            details: Some(DocumentDetails::default()),
            ..item()
        },
        with(|details| details.version_code = None),
        with(|details| details.version_code = Some(0)),
        with(|details| details.version_code = Some(-1)),
        with(|details| details.package_name = Some("org.example.other".into())),
    ] {
        assert_error(DELIVERY[0], details(item), "parse").await;
    }

    let mut unnamed = with(|details| details.package_name = None);
    unnamed.availability = None;
    let query = ResolveQuery::default();
    resolve_if(DELIVERY[0], details(unnamed), AAS, &query)
        .await
        .unwrap();
}

#[tokio::test]
async fn unavailable_app_is_not_acquired() {
    for (restriction, kind, reason) in [
        (2, "region_not_available", "country of the account"),
        (7, "unsupported", "doesn't own it"),
        (9, "unsupported", "to this device"),
        (10, "unsupported", "country or the mobile network"),
        (15, "unsupported", "anymore"),
        (99, "unsupported", "restriction 99"),
        (0, "unsupported", "restriction 0"),
        (-1, "unsupported", "restriction -1"),
    ] {
        let item = Item {
            availability: Some(Availability {
                restriction: Some(restriction),
            }),
            ..item()
        };
        let error = refused_before_the_purchase(item).await;
        assert_eq!(error.kind(), kind, "{error:?}");
        let message = error.to_string();
        assert!(message.contains(reason), "{message}");
        assert!(message.contains(APP), "{message}");
    }
}

/// The error for an app that must not be acquired.
async fn refused_before_the_purchase(item: Item) -> Error {
    let server =
        google(move |_, request| (path(request) == DELIVERY[0]).then(|| details(item.clone())))
            .await;
    let result = resolve(&store(&server, AAS)).await;
    assert_eq!(paths(&server).last().unwrap(), DELIVERY[0]);
    result.unwrap_err()
}

#[tokio::test]
async fn app_that_is_not_known_to_be_free_is_never_acquired() {
    let free = Offer {
        micros: Some(0),
        checkout_flow_required: Some(false),
        offer_type: Some(1),
    };
    let paid = Offer {
        micros: Some(990_000),
        ..free.clone()
    };
    let rental = Offer {
        offer_type: Some(3),
        ..free.clone()
    };
    for offer in [
        vec![],
        vec![rental.clone()],
        vec![paid.clone()],
        vec![free.clone(), paid.clone()],
        vec![Offer {
            offer_type: None,
            ..paid.clone()
        }],
        vec![Offer {
            micros: Some(-1),
            ..free.clone()
        }],
        vec![Offer {
            checkout_flow_required: Some(true),
            ..free.clone()
        }],
    ] {
        let error = refused_before_the_purchase(Item { offer, ..item() }).await;
        assert!(
            matches!(&error, Error::Unsupported(message) if message.contains("isn't free")),
            "{error:?}"
        );
    }

    let paid_rental = Offer {
        micros: Some(1),
        ..rental
    };
    for offer in [vec![free, paid_rental], vec![Offer::default()]] {
        let reply = details(Item { offer, ..item() });
        let query = ResolveQuery::default();
        resolve_if(DELIVERY[0], reply, AAS, &query).await.unwrap();
    }
}

#[tokio::test]
async fn delivery_status_says_why_there_are_no_files() {
    for (status, kind, reason) in [
        (2, "region_not_available", "country"),
        (3, "unsupported", "doesn't own it"),
        (7, "unsupported", "anymore"),
        (9, "unsupported", "to this device"),
        (0, "parse", "delivery status 0"),
        (99, "parse", "delivery status 99"),
        (-1, "parse", "delivery status -1"),
    ] {
        // The status counts, even if there are files.
        for data in [None, Some(AndroidAppDeliveryData::default())] {
            let error = error_of(DELIVERY[2], delivery(Some(status), data)).await;
            assert_eq!(error.kind(), kind, "{error:?}");
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    // 1 is the default, which the store may leave out.
    let server = google(|_, request| {
        (path(request) == DELIVERY[2]).then(|| delivery(None, Some(base(request))))
    })
    .await;
    resolve(&store(&server, AAS)).await.unwrap();
}

/// What the store says about a file.
#[derive(Clone)]
struct Claim {
    url: Option<String>,
    size: Option<i64>,
    sha1: Option<String>,
    sha256: Option<String>,
}

#[tokio::test]
async fn unusable_claims_about_any_file_are_errors() {
    let good = Claim {
        url: Some("https://example.com/hunter2".into()),
        size: None,
        sha1: None,
        sha256: None,
    };
    let with = |change: fn(&mut Claim)| {
        let mut claim = good.clone();
        change(&mut claim);
        claim
    };
    let no_url = with(|claim| claim.url = None);
    let sha1s = [
        with(|claim| claim.sha1 = Some(String::new())),
        with(|claim| claim.sha1 = Some("hunter2!".into())),
        // Base64 of 19 and 21 bytes.
        with(|claim| claim.sha1 = Some("A".repeat(26))),
        with(|claim| claim.sha1 = Some("A".repeat(28))),
        // The digest in hexadecimal digits, and in the other Base64 alphabet.
        with(|claim| claim.sha1 = Some("a".repeat(40))),
        with(|claim| claim.sha1 = Some("+/v7+/v7+/v7+/v7+/v7+/v7+/s".into())),
    ];
    let sha256s = [
        with(|claim| claim.sha256 = Some(String::new())),
        with(|claim| claim.sha256 = Some("hunter2!".into())),
        with(|claim| claim.sha256 = Some("A".repeat(42))),
        with(|claim| claim.sha256 = Some("A".repeat(44))),
        with(|claim| claim.sha256 = Some("a".repeat(64))),
    ];
    let others = [
        no_url,
        with(|claim| claim.url = Some(String::new())),
        with(|claim| claim.url = Some("/hunter2".into())),
        with(|claim| claim.url = Some("file:///hunter2".into())),
        with(|claim| claim.url = Some("ftp://example.com/hunter2".into())),
        // Nothing would show that somebody replaced the file on the way.
        with(|claim| claim.url = Some("http://example.com/hunter2".into())),
        with(|claim| claim.size = Some(-1)),
        with(|claim| claim.size = Some(i64::MIN)),
    ];

    for claim in sha1s.iter().chain(&sha256s).chain(&others).cloned() {
        let has_sha1 = claim.sha1.is_some();
        let has_sha256 = claim.sha256.is_some();
        let (of_base, of_split, of_dex, of_obb) =
            (claim.clone(), claim.clone(), claim.clone(), claim);
        let base_error = delivery_error(move |_| AndroidAppDeliveryData {
            download_url: of_base.url.clone(),
            download_size: of_base.size,
            sha1: of_base.sha1.clone(),
            sha256: of_base.sha256.clone(),
            ..AndroidAppDeliveryData::default()
        });
        let split_error = delivery_error(move |request| AndroidAppDeliveryData {
            split_delivery_data: vec![SplitDeliveryData {
                name: Some("config.x86".into()),
                download_url: of_split.url.clone(),
                download_size: of_split.size,
                sha1: of_split.sha1.clone(),
                sha256: of_split.sha256.clone(),
            }],
            ..base(request)
        });
        let mut errors = vec![base_error.await, split_error.await];
        // Only one kind of checksum is known for the other files.
        if !has_sha1 {
            let error = delivery_error(move |request| AndroidAppDeliveryData {
                dex_metadata: Some(DexMetadata {
                    download_url: of_dex.url.clone(),
                    download_size: of_dex.size,
                    sha256: of_dex.sha256.clone(),
                }),
                ..base(request)
            });
            errors.push(error.await);
        }
        if !has_sha256 {
            let error = delivery_error(move |request| AndroidAppDeliveryData {
                additional_file: vec![AppFileMetadata {
                    file_type: Some(0),
                    version_code: Some(1),
                    download_url: of_obb.url.clone(),
                    size: of_obb.size,
                    sha1: of_obb.sha1.clone(),
                }],
                ..base(request)
            });
            errors.push(error.await);
        }
        for error in errors {
            assert!(matches!(error, Error::Parse(_)), "{error:?}");
        }
    }
}

#[tokio::test]
async fn files_that_can_not_be_named_are_errors() {
    for name in [None, Some(String::new())] {
        let error = delivery_error(move |request| AndroidAppDeliveryData {
            split_delivery_data: vec![SplitDeliveryData {
                name: name.clone(),
                download_url: file(request, "split"),
                sha1: sha1(),
                ..SplitDeliveryData::default()
            }],
            ..base(request)
        })
        .await;
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
    }
    for (file_type, version_code) in [(2, 1), (-1, 1), (0, -1)] {
        let error = delivery_error(move |request| AndroidAppDeliveryData {
            additional_file: vec![AppFileMetadata {
                file_type: Some(file_type),
                version_code: Some(version_code),
                size: None,
                download_url: file(request, "obb"),
                sha1: sha1(),
            }],
            ..base(request)
        })
        .await;
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
    }
}
