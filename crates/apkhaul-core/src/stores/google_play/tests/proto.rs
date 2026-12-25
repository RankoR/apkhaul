use super::super::proto::{
    AndroidAppDeliveryData, AndroidBuild, AndroidCheckinResponse, AppDetails, AppFileMetadata,
    DeliveryResponse, DeviceConfiguration, DeviceFeature, Offer, Record, ResponseWrapper,
    SplitDeliveryData,
};
use super::*;
use crate::Error;
use crate::tests::protobuf::{Fields, bytes, varint};

fn reason<T: std::fmt::Debug>(result: Result<T>) -> String {
    match result {
        Err(Error::Parse(reason)) => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn messages_have_the_encoding_of_protobuf() {
    // `ResponseWrapper.payload.deliveryResponse` with a status and `appDeliveryData`, which has a
    // size, a split with a name, and the served version.
    let data = Fields::default()
        .number(1, 300)
        .bytes(15, bytes(1, "config.en"))
        .number(29, 42)
        .encode();
    let response = Fields::default().number(1, 1).bytes(2, data).encode();
    let encoded = bytes(1, bytes(21, response));

    let decoded = ResponseWrapper::decode(&encoded).unwrap();

    let expected = AndroidAppDeliveryData {
        download_size: Some(300),
        split_delivery_data: vec![SplitDeliveryData {
            name: Some("config.en".into()),
            ..SplitDeliveryData::default()
        }],
        served_version_code: Some(42),
        ..AndroidAppDeliveryData::default()
    };
    let response = decoded.payload.clone().unwrap().delivery_response.unwrap();
    assert_eq!(
        response,
        DeliveryResponse {
            status: Some(1),
            app_delivery_data: Some(expected),
        }
    );
    assert_eq!(decoded.encode(), encoded);

    // The device ID has eight bytes in little-endian order.
    let checkin = [0x39, 1, 0, 0, 0, 0, 0, 0, 0xf0];
    let decoded = AndroidCheckinResponse::decode(&checkin).unwrap();
    assert_eq!(decoded.android_id, Some(0xf000_0000_0000_0001));
    assert_eq!(decoded.encode(), checkin);
}

#[test]
fn all_types_survive_encoding() {
    let configuration = DeviceConfiguration {
        touch_screen: Some(-1),
        keyboard: Some(i32::MAX),
        navigation: Some(i32::MIN),
        screen_layout: Some(0),
        has_hard_keyboard: Some(true),
        has_five_way_navigation: Some(false),
        native_platform: vec!["x86".into(), String::new()],
        device_feature: vec![DeviceFeature::default(), DeviceFeature::default()],
        ..DeviceConfiguration::default()
    };
    let decoded = DeviceConfiguration::decode(&configuration.encode()).unwrap();
    assert_eq!(decoded, configuration);

    for timestamp in [i64::MIN, -1, 0, i64::MAX] {
        let build = AndroidBuild {
            timestamp: Some(timestamp),
            ..AndroidBuild::default()
        };
        assert_eq!(AndroidBuild::decode(&build.encode()).unwrap(), build);
    }
}

#[test]
fn absent_fields_are_told_apart_from_default_values() {
    assert_eq!(Offer::decode(&[]).unwrap(), Offer::default());
    let offer = Offer::decode(&Fields::default().number(1, 0).encode()).unwrap();
    assert_eq!(offer.micros, Some(0));
    assert_eq!(offer.offer_type, None);
}

#[test]
fn malformed_fields_are_errors() {
    for value in [
        1 << 31,
        1 << 32,
        u64::from(u32::MAX),
        i64::MIN.cast_unsigned(),
    ] {
        let data = Fields::default().number(8, value).encode();
        assert!(reason(Offer::decode(&data)).contains("field 8 has more than 32 bits"));
    }
    for (field, expected) in [
        (varint(4 << 3), "ends too early"),
        (bytes(4, [0xff]), "isn't valid UTF-8"),
        (Fields::default().number(4, 1).encode(), "isn't text"),
        (bytes(3, "1"), "isn't an integer"),
        ([bytes(4, "1"), bytes(4, "2")].concat(), "more than once"),
    ] {
        let reason = reason(AppDetails::decode(&field));
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn repeated_fields_are_limited() {
    let decode = |number: u64, count| {
        let data = AndroidAppDeliveryData::decode(&bytes(number, "").repeat(count))?;
        Ok(data.split_delivery_data.len() + data.additional_file.len())
    };
    for number in [4, 15] {
        assert_eq!(decode(number, 1000).unwrap(), 1000);
        // As many as the longest answer has room for.
        for count in [1001, 1 << 20] {
            let expected = format!("field {number} occurs more than 1000 times");
            assert!(reason(decode(number, count)).contains(&expected));
        }
    }
    let platforms = DeviceConfiguration::decode(&bytes(11, "x86").repeat(1001));
    assert!(reason(platforms).contains("more than 1000 times"));
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    // Only known fields are followed, so messages in messages end somewhere.
    let mut nested = Vec::new();
    for _ in 0..1000 {
        nested = bytes(1, &nested);
    }
    let groups = [vec![0x1b; 1 << 20], vec![0x1c; 1 << 20]].concat();
    for data in [nested.clone(), bytes(1, bytes(2, nested)), bytes(1, groups)] {
        // The stack that a new thread has by default.
        let thread = std::thread::Builder::new().stack_size(2 << 20);
        let decode = move || ResponseWrapper::decode(&data);
        thread.spawn(decode).unwrap().join().unwrap().unwrap();
    }
}

#[test]
fn debug_output_has_no_content() {
    let file = AppFileMetadata {
        download_url: Some(SECRET.into()),
        ..AppFileMetadata::default()
    };

    assert_eq!(format!("{:?}", checkin()), "AndroidCheckinResponse { .. }");
    assert_eq!(format!("{file:?}"), "AppFileMetadata { .. }");
}
