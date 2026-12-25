use crate::Error;
use crate::config::GalaxyStoreConfig;
use crate::model::Abi;
use crate::stores::galaxy_store::GalaxyStore;
use crate::stores::galaxy_store::phone::Phone;
use crate::tests::server::{client, config};

#[test]
fn model_is_from_the_time_of_the_api_level() {
    let options = config("").galaxy_store;
    for (sdk, model) in [
        (0, "SM-G900F"),
        (23, "SM-G900F"),
        (24, "SM-G950F"),
        (27, "SM-G950F"),
        (28, "SM-G975F"),
        (29, "SM-G975F"),
        (30, "SM-G998B"),
        (35, "SM-G998B"),
        (36, "SM-S948B"),
        (u32::MAX, "SM-S948B"),
    ] {
        let phone = Phone::new(&options, Some(sdk));
        assert_eq!((phone.sdk, phone.model), (sdk, model));
        assert!(phone.is_sdk_requested);
    }
    let phone = Phone::new(&options, None);
    assert_eq!((phone.sdk, phone.model), (37, "SM-S948B"));
    assert!(!phone.is_sdk_requested);
}

#[test]
fn configured_phone_is_used() {
    let options = |lines| config(&format!("[stores.galaxy-store]\n{lines}")).galaxy_store;

    let old = options("sdk = 29");
    let phone = Phone::new(&old, None);
    assert_eq!((phone.sdk, phone.model), (29, "SM-G975F"));

    let own = options("sdk = 34\ndevice = 'SM-A556B'");
    for (requested, sdk) in [(None, 34), (Some(35), 35), (Some(21), 21)] {
        let phone = Phone::new(&own, requested);
        assert_eq!((phone.sdk, phone.model), (sdk, "SM-A556B"));
    }
}

#[test]
fn malformed_options_are_rejected() {
    let build = |change: &dyn Fn(&mut GalaxyStoreConfig)| {
        let mut config = config("");
        change(&mut config.galaxy_store);
        GalaxyStore::new(&config, client(&config)).map(|_| ())
    };
    let check = |name: &str, value: &str| {
        build(&|options| {
            let value = value.to_owned();
            match name {
                "device" => options.device = Some(value),
                "mcc" => options.mcc = value,
                "mnc" => options.mnc = value,
                "csc" => options.csc = value,
                _ => options.arch = value.parse().unwrap(),
            }
        })
    };
    let long = "A".repeat(33);
    for (name, values) in [
        (
            "device",
            &["", "sm-s948b", "SM S948B", "SM-S948B&x=1", "SM-Ä", &long][..],
        ),
        ("mcc", &["", "26", "2622", "26a", "+26", "２６２"]),
        ("mnc", &["", "1", "0100", "O1", "-1"]),
        ("csc", &["", "DB", "DBTT", "dbt", "D&T", "Ä1"]),
        ("arch", &["x86", "x86_64", "armeabi", "universal"]),
    ] {
        for value in values {
            let result = check(name, value);
            let Err(Error::InvalidConfig(message)) = result else {
                panic!("{name} {value:?}: {result:?}");
            };
            assert!(message.contains(name), "{message}");
            assert!(message.contains(&format!("{value:?}")), "{message}");
        }
    }
    for (name, value) in [
        ("device", "GT-I9300"),
        ("device", "SCG28"),
        ("device", &long[1..]),
        ("mcc", "310"),
        ("mnc", "410"),
        ("csc", "O2U"),
        ("arch", Abi::ArmeabiV7a.as_str()),
    ] {
        check(name, value).unwrap();
    }
}
