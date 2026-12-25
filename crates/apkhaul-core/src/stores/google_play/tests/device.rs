use std::collections::HashSet;
use std::path::PathBuf;

use super::super::device::{Device, Devices};
use super::*;
use crate::Error;
use crate::model::Abi;

const COMPLETE: &str = "\
Build.DEVICE=toaster
Build.HARDWARE=toaster
Build.ID=ABC
Build.MODEL=Toaster 3000
Build.PRODUCT=toaster
Build.VERSION.RELEASE=14
Build.VERSION.SDK_INT=34
Features=android.hardware.wifi,android.hardware.camera
GL.Extensions=GL_a,GL_b
GSF.version=1234
Locales=en_US,de_DE
Platforms=x86_64,x86
Vending.version=5678
Vending.versionString=1.2
";

fn devices(lines: &str) -> Result<Devices> {
    Devices::from_config(&options(lines).google_play)
}

/// The result of reading a properties file, which gets a directory of its own.
fn from_file(content: &str, lines: &str) -> Result<Devices> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("device.properties");
    std::fs::write(&path, content).unwrap();
    let mut config = options(lines).google_play;
    config.device_properties_file = Some(path);
    Devices::from_config(&config)
}

fn default_of(devices: &Devices) -> Device {
    devices.for_query(&[], None).unwrap()
}

fn invalid(result: Result<Devices>) -> String {
    match result {
        Err(Error::InvalidConfig(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[test]
fn built_in_devices_are_complete() {
    for (name, platforms, sdk, release) in [
        ("px_6a", "arm64-v8a;armeabi-v7a;armeabi", 37, "17"),
        ("px_9a", "arm64-v8a", 37, "17"),
        ("emulator_x86_64", "x86_64;arm64-v8a", 36, "16"),
    ] {
        let device = default_of(&devices(&format!("device = '{name}'")).unwrap());

        assert_eq!(device.name, name);
        assert_eq!(device.platforms(), platforms);
        assert_eq!(device.sdk(), sdk.to_string());
        assert_eq!(device.get("Build.VERSION.RELEASE"), release);
        let configuration = device.configuration();
        for number in [
            configuration.touch_screen,
            configuration.keyboard,
            configuration.navigation,
            configuration.screen_layout,
            configuration.screen_density,
            configuration.screen_width,
            configuration.screen_height,
            configuration.gl_es_version,
        ] {
            assert!(number.unwrap() > 0, "{name}");
        }
        assert_eq!(configuration.has_hard_keyboard, Some(false));
        assert_eq!(configuration.has_five_way_navigation, Some(false));
        let features = &configuration.system_available_feature;
        assert_eq!(configuration.device_feature.len(), features.len());
        for list in [
            features,
            &configuration.system_shared_library,
            &configuration.system_supported_locale,
            &configuration.gl_extension,
        ] {
            assert!(!list.is_empty(), "{name}");
            let unique: HashSet<_> = list.iter().collect();
            assert_eq!(unique.len(), list.len(), "{name}");
        }
        let build = device.checkin(7).build.unwrap();
        let fingerprint = build.id.unwrap();
        assert!(
            fingerprint.contains(&format!(":{release}/")),
            "{fingerprint}"
        );
        assert_eq!(build.timestamp, Some(7));
        assert_eq!(build.sdk_version, Some(sdk));
        assert_eq!(build.google_services, Some(251_333_035));
    }
}

#[test]
fn built_in_device_is_chosen_by_the_preferred_abi() {
    let devices = devices("").unwrap();
    for (abis, name, platforms) in [
        (vec![], "px_6a", "arm64-v8a;armeabi-v7a;armeabi"),
        (
            vec![Abi::Universal],
            "px_6a",
            "arm64-v8a;armeabi-v7a;armeabi",
        ),
        (vec![Abi::Arm64V8a], "px_6a", "arm64-v8a"),
        (vec![Abi::ArmeabiV7a], "px_6a", "armeabi-v7a"),
        (vec![Abi::X86_64], "emulator_x86_64", "x86_64"),
        (
            vec![Abi::X86_64, Abi::Arm64V8a],
            "emulator_x86_64",
            "x86_64;arm64-v8a",
        ),
        (
            vec![Abi::Arm64V8a, Abi::X86_64],
            "px_6a",
            "arm64-v8a;x86_64",
        ),
        (
            vec![Abi::Universal, Abi::X86_64],
            "emulator_x86_64",
            "x86_64",
        ),
        // No device has it, so the default one claims to.
        (vec![Abi::X86], "px_6a", "x86"),
    ] {
        let device = devices.for_query(&abis, None).unwrap();
        assert_eq!(device.name, name, "{abis:?}");
        assert_eq!(device.platforms(), platforms, "{abis:?}");
    }
}

#[test]
fn sdk_of_the_query_replaces_that_of_the_device() {
    let devices = devices("").unwrap();
    for (sdk, release) in [
        (21, "5.0"),
        (25, "7.1"),
        (28, "9"),
        (30, "11"),
        (32, "12"),
        (33, "13"),
        (36, "16"),
        (37, "17"),
    ] {
        let device = devices.for_query(&[], Some(sdk)).unwrap();
        assert_eq!(device.sdk(), sdk.to_string());
        assert_eq!(device.get("Build.VERSION.RELEASE"), release);
        assert_eq!(
            device.checkin(0).build.unwrap().sdk_version,
            i32::try_from(sdk).ok()
        );
    }
    for sdk in [0, 20, 38, u32::MAX] {
        let result = devices.for_query(&[], Some(sdk));
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }

    // A device from a file can have a version that isn't in the table.
    let content = COMPLETE.replace("SDK_INT=34", "SDK_INT=99");
    let device = from_file(&content, "").unwrap().for_query(&[], Some(99));
    assert_eq!(device.unwrap().get("Build.VERSION.RELEASE"), "14");
}

#[test]
fn own_device_is_read_from_a_file() {
    let content = format!(
        "# comment\n! comment\n\n{COMPLETE}\
         Build.FINGERPRINT = a/b\\:14/c\\=d\\#e\\!f\\\\g\\h\\\n\
         SimOperator=310260\n\
         CellOperator=310\n\
         Roaming=mobile-notroaming\n\
         HasHardKeyboard=true\n\
         Unknown.Key=anything\n"
    );
    let device = default_of(&from_file(&content.replace('\n', "\r\n"), "").unwrap());

    assert_eq!(device.name, "default");
    assert_eq!(device.sim_operator(), Some("310260"));
    let checkin = device.checkin(0);
    assert_eq!(checkin.sim_operator.as_deref(), Some("310260"));
    assert_eq!(checkin.cell_operator.as_deref(), Some("310"));
    assert_eq!(checkin.roaming.as_deref(), Some("mobile-notroaming"));
    let build = checkin.build.unwrap();
    assert_eq!(build.id.as_deref(), Some(r"a/b:14/c=d#e!f\g\h\"));
    // What the file doesn't say is left out.
    assert_eq!(build.radio, None);
    let configuration = device.configuration();
    assert_eq!(configuration.has_hard_keyboard, Some(true));
    assert_eq!(configuration.touch_screen, None);
    assert_eq!(configuration.native_platform, ["x86_64", "x86"]);
    assert_eq!(configuration.system_supported_locale, ["en_US", "de_DE"]);
    assert_eq!(
        device.store_user_agent(),
        "Android-Finsky/1.2 (api=3,versionCode=5678,sdk=34,device=toaster,hardware=toaster,\
         product=toaster,platformVersionRelease=14,model=Toaster 3000,buildId=ABC,isWideScreen=0,\
         supportedAbis=x86_64;x86)"
    );
}

#[test]
fn device_is_chosen_by_name() {
    let several = format!("[one]\n{COMPLETE}\n[two]\n{COMPLETE}");

    let two = default_of(&from_file(&several, "device = 'two'").unwrap());
    assert_eq!(two.name, "two");
    // The built-in ones are still there.
    let built_in = default_of(&from_file(&several, "device = 'px_9a'").unwrap());
    assert_eq!(built_in.name, "px_9a");
    // An own one with the same name comes first.
    let own = format!("[px_9a]\n{COMPLETE}");
    let own = default_of(&from_file(&own, "device = 'px_9a'").unwrap());
    assert_eq!(own.sdk(), "34");
    // Only this one is used, whatever the query asks for.
    let device = devices("device = 'px_9a'").unwrap();
    let device = device.for_query(&[Abi::X86_64], None).unwrap();
    assert_eq!(device.name, "px_9a");

    let message = invalid(from_file(&several, ""));
    assert!(message.contains("choose one of one, two"), "{message}");
    let message = invalid(from_file(&several, "device = 'three'"));
    assert!(
        message.contains("one, two, px_6a, px_9a, emulator_x86_64"),
        "{message}"
    );
    let message = invalid(devices("device = 'one'"));
    assert!(message.contains("unknown device \"one\""), "{message}");
}

#[test]
fn malformed_properties_are_errors() {
    for line in COMPLETE.lines() {
        let key = line.split_once('=').unwrap().0;
        for content in [
            COMPLETE.replace(&format!("{line}\n"), ""),
            COMPLETE.replace(line, &format!("{key}=")),
        ] {
            let message = invalid(from_file(&content, ""));
            assert!(message.contains(&format!("{key} of device")), "{message}");
            assert!(message.contains("is missing"), "{message}");
            assert!(message.contains("device.properties"), "{message}");
        }
    }
    for (extra, expected) in [
        (
            "TouchScreen=three",
            "TouchScreen of device \"default\" is not a number",
        ),
        (
            "GL.Version=99999999999",
            "GL.Version of device \"default\" is not a number",
        ),
        ("HasHardKeyboard=1", "neither true nor false"),
        ("HasFiveWayNavigation=", "neither true nor false"),
        ("Client=a\tb", "control character"),
        ("Client=a\u{7f}", "control character"),
        ("no equals sign", "line 15: expected key=value"),
        ("[default]", "line 15: another device \"default\""),
        ("[empty]", "of device \"empty\" is missing"),
    ] {
        let message = invalid(from_file(&format!("{COMPLETE}{extra}\n"), ""));
        assert!(message.contains(expected), "{message}");
    }
    for content in ["", "# only a comment\n"] {
        assert!(invalid(from_file(content, "")).contains("no device"));
    }
}

#[test]
fn unreadable_properties_file_is_an_error() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = options("").google_play;
    for path in [
        directory.path().join("missing"),
        PathBuf::from(directory.path()),
    ] {
        config.device_properties_file = Some(path.clone());
        let result = Devices::from_config(&config);
        let Err(Error::Io { context, .. }) = result else {
            panic!("{result:?}");
        };
        assert!(context.contains(path.to_str().unwrap()), "{context}");
    }
}

/// Finds a package as a device with these properties.
async fn resolve_as(server: &Server, properties: &str) -> Result<ResolvedRelease> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("device.properties");
    std::fs::write(&path, properties).unwrap();
    let mut config = options(AAS);
    config.google_play.device_properties_file = Some(path);
    resolve(&build(&server.url("/"), &config)?).await
}

#[tokio::test]
async fn mobile_network_is_sent_if_the_device_has_one() {
    let server = google(|_, _| None).await;

    resolve_as(&server, COMPLETE).await.unwrap();
    let properties = format!("{COMPLETE}SimOperator=310260\n");
    resolve_as(&server, &properties).await.unwrap();

    for (number, operator) in [(0, None), (1, Some("310260"))] {
        let details = request_to(&server, "/fdfe/details", number);
        assert_eq!(details.header("x-dfe-mccmcn"), operator);
    }
}

#[tokio::test]
async fn property_that_can_not_be_sent_is_an_error() {
    let server = google(|_, _| None).await;

    let result = resolve_as(&server, &COMPLETE.replace("Toaster 3000", "Töster")).await;

    let Err(Error::InvalidConfig(message)) = result else {
        panic!("{result:?}");
    };
    assert!(message.contains("Töster"), "{message}");
}
