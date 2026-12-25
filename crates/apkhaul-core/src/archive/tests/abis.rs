use super::open;
use crate::archive::abis::is_resource_split;
use crate::archive::{Abis, nested_apk};
use crate::model::Abi;
use crate::tests::zip::Zip;
use crate::{Error, Result};

fn with_files(names: &[&str]) -> Zip {
    names
        .iter()
        .fold(Zip::new(), |zip, name| zip.stored(name, ""))
}

fn of_libraries(names: &[&str]) -> Result<Vec<Abi>> {
    let archive = open(&with_files(names).build()).unwrap();
    let abis = Abis::of_libraries(archive.entries())?;
    Ok(abis.iter().collect())
}

fn of_splits(names: &[&str]) -> Vec<Abi> {
    let names = names.iter().filter_map(|name| nested_apk(name));
    Abis::of_splits(names).iter().collect()
}

#[test]
fn every_library_directory_counts() {
    let found = of_libraries(&[
        "classes.dex",
        "lib/armeabi-v7a/liba.so",
        "lib/arm64-v8a/liba.so",
        "lib/arm64-v8a/libb.so",
        "lib/x86_64/liba.so",
        "lib/riscv64/liba.so",
    ]);

    let expected = [Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86_64, Abi::Riscv64];
    assert_eq!(found.unwrap(), expected);
}

#[test]
fn names_that_the_installer_ignores_do_not_count() {
    let found = of_libraries(&[
        "lib/",
        "lib/x86/",
        "lib/x86/readme.txt",
        "lib/x86/gdbserver",
        "lib/x86/nested/liba.so",
        "lib/liba.so",
        "assets/lib/x86/liba.so",
        "libs/x86/liba.so",
    ]);

    assert_eq!(found.unwrap(), []);
}

#[test]
fn code_for_an_unknown_abi_is_not_mistaken_for_no_code() {
    for directory in ["loongarch64", "universal", "ARM64-V8A"] {
        let library = format!("lib/{directory}/liba.so");

        let result = of_libraries(&[&library]);
        assert!(
            matches!(&result, Err(Error::Unsupported(message)) if message.contains(directory)),
            "{result:?}"
        );

        let both = of_libraries(&[&library, "lib/x86/liba.so"]);
        assert_eq!(both.unwrap(), [Abi::X86]);
    }
}

#[test]
fn splits_are_recognized_by_their_names() {
    for (name, abi) in [
        ("config.arm64_v8a.apk", Abi::Arm64V8a),
        ("split_config.armeabi_v7a.apk", Abi::ArmeabiV7a),
        ("split_feature.config.x86_64.apk", Abi::X86_64),
        ("feature.config.x86.apk", Abi::X86),
        ("config.arm64-v8a.apk", Abi::Arm64V8a),
        ("config.armeabi.apk", Abi::Armeabi),
    ] {
        assert_eq!(of_splits(&[name]), [abi], "{name}");
    }
    let others = [
        "config.en.apk",
        "config.xxhdpi.apk",
        "config.universal.apk",
        "myconfig.x86.apk",
        "config.x86.txt",
        "org.example.app.apk",
        "x86.apk",
    ];
    assert_eq!(of_splits(&others), []);
}

#[test]
fn only_splits_for_resources_need_no_look() {
    for name in [
        "config.en",
        "split_config.fil",
        "config.xxhdpi",
        "split_config.tvdpi",
    ] {
        assert!(is_resource_split(name), "{name}");
    }
    for name in [
        "base",
        "en",
        "config",
        "split_config",
        "config.x86",
        "config.mips",
        "config.loongarch64",
        "config.example.app",
        "feature.config.en",
    ] {
        assert!(!is_resource_split(name), "{name}");
    }
}

#[test]
fn apks_are_found_anywhere_in_an_xapk() {
    for (entry, name) in [
        ("base.apk", Some("base")),
        ("org.example.app.APK", Some("org.example.app")),
        (
            "splits/arm64/config.arm64_v8a.apk",
            Some("config.arm64_v8a"),
        ),
        (".apk", Some("")),
        ("base.apk/", None),
        ("base.apk/icon.png", None),
        ("base.apks", None),
        ("apk", None),
    ] {
        assert_eq!(nested_apk(entry), name, "{entry}");
    }
}

#[test]
fn no_native_code_means_every_abi() {
    let archive = open(&with_files(&["lib/x86/liba.so"]).build()).unwrap();
    let x86 = Abis::of_libraries(archive.entries()).unwrap();
    assert!(!x86.is_empty() && x86.supports(Abi::X86) && !x86.supports(Abi::Arm64V8a));
    assert_eq!(Vec::from(x86), [Abi::X86]);

    let archive = open(&with_files(&["classes.dex"]).build()).unwrap();
    let none = Abis::of_libraries(archive.entries()).unwrap();
    assert!(none.is_empty() && none.supports(Abi::Arm64V8a));
    // An empty list in the model stands for unknown ABIs.
    assert_eq!(Vec::from(none), [Abi::Universal]);
}
