use std::collections::HashSet;
use std::path::{Component, Path};

use super::{FilenameTemplate, MAX_NAME};
use crate::Error;
use crate::model::{
    Abi, ArtifactKind, Checksum, DownloadArtifact, DownloadUrl, ReleaseVariant, ResolvedRelease,
    TrustLevel,
};

fn artifact(kind: ArtifactKind, name: Option<&str>) -> DownloadArtifact {
    DownloadArtifact {
        kind,
        name: name.map(str::to_owned),
        url: DownloadUrl::parse("https://example.org/file").unwrap(),
        size: Some(1),
        checksums: Vec::new(),
    }
}

fn variant(artifacts: Vec<DownloadArtifact>) -> ReleaseVariant {
    ReleaseVariant {
        version_code: Some(7),
        abis: vec![Abi::Arm64V8a],
        artifacts,
    }
}

fn release(variants: Vec<ReleaseVariant>) -> ResolvedRelease {
    ResolvedRelease {
        source: "f-droid".into(),
        package_id: "org.example.app".parse().unwrap(),
        version_name: Some("1.2".into()),
        trust_level: TrustLevel::VerifiedOfficial,
        variants,
    }
}

fn apk() -> ResolvedRelease {
    release(vec![variant(vec![artifact(ArtifactKind::Apk, None)])])
}

/// Paths of all files with `/` between the names.
fn paths(template: &str, release: &ResolvedRelease) -> Vec<String> {
    let template: FilenameTemplate = template.parse().unwrap();
    let mut paths = Vec::new();
    for variant in &release.variants {
        for artifact in &variant.artifacts {
            let path = template.path(release, variant, artifact);
            assert!(is_inside(&path), "{path:?}");
            let names = path.iter().map(|name| name.to_str().unwrap());
            paths.push(names.collect::<Vec<_>>().join("/"));
        }
    }
    paths
}

fn is_inside(path: &Path) -> bool {
    path.components()
        .all(|it| matches!(it, Component::Normal(_)))
}

/// Path of the only file if the store says that this is the version.
fn path_of_version(template: &str, version: &str) -> String {
    let mut release = apk();
    release.version_name = Some(version.into());
    paths(template, &release).remove(0)
}

#[test]
fn the_default_has_everything_that_tells_builds_apart() {
    assert_eq!(
        paths(FilenameTemplate::DEFAULT, &apk()),
        ["org.example.app-1.2-7-arm64-v8a-f-droid.apk"]
    );

    let mut others = [(); 5].map(|()| apk());
    others[1].version_name = Some("1.3".into());
    others[2].variants[0].version_code = Some(8);
    others[3].variants[0].abis = vec![Abi::X86];
    others[4].source = "izzyondroid".into();
    let paths: HashSet<_> = others
        .iter()
        .flat_map(|it| paths(FilenameTemplate::DEFAULT, it))
        .collect();
    assert_eq!(paths.len(), others.len());
}

#[test]
fn what_the_store_does_not_say_is_unknown() {
    let mut release = apk();
    release.version_name = None;
    release.variants[0].version_code = None;
    release.variants[0].abis = Vec::new();

    assert_eq!(
        paths(FilenameTemplate::DEFAULT, &release),
        ["org.example.app-unknown-unknown-unknown-f-droid.apk"]
    );
}

#[test]
fn a_value_is_not_mistaken_for_another_one() {
    let path = |version: Option<&str>, code| {
        let mut release = apk();
        release.version_name = version.map(str::to_owned);
        release.variants[0].version_code = code;
        paths(FilenameTemplate::DEFAULT, &release).remove(0)
    };

    assert_ne!(path(None, Some(7)), path(Some("unknown"), Some(7)));
    assert_ne!(path(Some("1-"), Some(3)), path(Some("1"), Some(-3)));
    // Both have a hash.
    assert_ne!(path(Some("/1-"), Some(3)), path(Some("/1"), Some(-3)));
}

#[test]
fn a_directory_does_not_have_the_name_of_a_file() {
    let mut release = release(vec![variant(vec![
        artifact(ArtifactKind::Apk, None),
        artifact(ArtifactKind::SplitApk, Some("config.en")),
    ])]);
    for package in [
        "org.example.apk",
        "org.example.XAPK",
        "org.example.apk.part",
        "org.example.apk.part.info",
    ] {
        release.package_id = package.parse().unwrap();
        for path in paths("{package}", &release) {
            assert!(path.starts_with(&format!("{package}~")), "{path}");
        }
    }
    for package in [
        "org.example.info",
        "org.example.part",
        "org.example.apk.info",
    ] {
        release.package_id = package.parse().unwrap();
        assert_eq!(
            paths("{package}", &release)[0],
            format!("{package}/base.apk")
        );
    }
}

#[test]
fn the_order_of_the_abis_does_not_matter() {
    let mut release = apk();
    for abis in [
        vec![Abi::X86, Abi::Arm64V8a],
        vec![Abi::Arm64V8a, Abi::X86, Abi::X86],
    ] {
        release.variants[0].abis = abis;
        assert_eq!(paths("{abi}", &release), ["arm64-v8a+x86.apk"]);
    }
}

#[test]
fn a_template_can_have_directories_and_text() {
    assert_eq!(
        paths("apps/{source}/.{package} v{version_code}", &apk()),
        ["apps/f-droid/.org.example.app v7.apk"]
    );
}

#[test]
fn a_malformed_template_is_an_error() {
    for (template, message) in [
        ("", "relative path"),
        ("/{package}", "relative path"),
        ("{package}/", "relative path"),
        ("a//b", "relative path"),
        ("..", "ends with a dot"),
        ("../{package}", "ends with a dot"),
        ("a/./b", "ends with a dot"),
        ("a /{package}", "ends with a dot or a space"),
        (
            "{packag}",
            "unknown placeholder \"{packag}\", expected one of {package}, {version_name}",
        ),
        ("{}", "unknown placeholder"),
        ("{{package}}", "unknown placeholder"),
        ("{package", "no closing brace"),
        ("{a/b}", "no closing brace"),
        ("package}", "'}' isn't possible"),
        ("C:{package}", "':' isn't possible"),
        ("a\\{package}", "'\\\\' isn't possible"),
        ("~/{package}", "'~' isn't possible"),
        ("a\n{package}", "'\\n' isn't possible"),
        ("{package}.apk", "leave it out"),
        ("{package}.XAPK", "leave it out"),
    ] {
        match template.parse::<FilenameTemplate>() {
            Err(Error::Parse(error)) => assert!(error.contains(message), "{template:?}: {error}"),
            other => panic!("{template:?}: {other:?}"),
        }
    }
}

#[test]
fn a_value_adds_no_directory_and_leaves_none() {
    for version in [
        "../../etc/passwd",
        "..",
        ".",
        "/etc/passwd",
        "a/../b",
        "C:\\Windows",
        "\\\\server\\share",
        "a\0b",
        "file:stream",
    ] {
        let path = path_of_version("{version_name}/{version_name}", version);
        assert_eq!(path.split('/').count(), 2, "{version:?}: {path}");
        assert!(!path.contains(['\\', ':', '\0']), "{version:?}: {path}");
    }
}

#[test]
fn a_changed_name_has_a_hash_of_the_original() {
    // `printf v3:1/2 | sha256sum`
    assert_eq!(
        path_of_version("v{version_name}", "1/2"),
        "v1_2~d3dca62c.apk"
    );
    let versions = [
        "1/2",
        "1:2",
        "1_2",
        "1\n2",
        "1\u{202e}2",
        "1~2",
        "1_2~d3dca62c",
    ];
    let paths: HashSet<_> = versions
        .iter()
        .map(|version| path_of_version("v{version_name}", version))
        .collect();
    assert_eq!(paths.len(), versions.len(), "{paths:?}");
}

#[test]
fn a_name_is_possible_on_windows() {
    for (version, start) in [
        ("con", "_con~"),
        ("NUL.txt", "_NUL.txt~"),
        ("Com1", "_Com1~"),
        ("lpt³.x", "_lpt³.x~"),
        ("aux .x", "_aux .x~"),
        ("CONOUT$", "_CONOUT$~"),
        ("1.0.", "1.0_~"),
        ("1.0. .", "1.0___~"),
        ("a*?\"<>|", "a______~"),
    ] {
        let path = path_of_version("{version_name}/x", version);
        assert!(path.starts_with(start), "{version:?}: {path}");
    }
    for version in ["console", "com", "com10", "com1a", "lpt", "1.0", "正式版"] {
        assert_eq!(
            path_of_version("{version_name}", version),
            format!("{version}.apk")
        );
    }
}

#[test]
fn a_value_does_not_hide_a_file() {
    assert!(path_of_version("{version_name}", ".profile").starts_with("_profile~"));
    assert_eq!(path_of_version("v{version_name}", ".1"), "v.1.apk");
}

#[test]
fn a_long_name_is_shortened() {
    let versions = ["ä".repeat(300), "ä".repeat(301), "a".repeat(MAX_NAME + 1)];
    let paths = versions.map(|version| path_of_version("{version_name}", &version));
    for path in &paths {
        let name = path.strip_suffix(".apk").unwrap();
        assert!((MAX_NAME - 1..=MAX_NAME).contains(&name.len()), "{path}");
    }
    assert_ne!(paths[0], paths[1]);

    let longest = "a".repeat(MAX_NAME);
    assert_eq!(
        path_of_version("{version_name}", &longest),
        format!("{longest}.apk")
    );
}

#[test]
fn several_files_are_in_a_directory_with_the_names_of_android() {
    let release = release(vec![variant(vec![
        artifact(ArtifactKind::Apk, Some("whatever")),
        artifact(ArtifactKind::SplitApk, Some("config.arm64_v8a")),
        artifact(ArtifactKind::SplitApk, Some("config.en.apk")),
        artifact(ArtifactKind::SplitApk, Some("split_config.fr")),
        artifact(ArtifactKind::DexMetadata, None),
        artifact(ArtifactKind::Obb, Some("main.007.org.example.app.obb")),
        artifact(ArtifactKind::Obb, Some("patch.7.org.example.app.obb")),
    ])]);

    assert_eq!(
        paths("{package}", &release),
        [
            "org.example.app/base.apk",
            "org.example.app/split_config.arm64_v8a.apk",
            "org.example.app/split_config.en.apk",
            "org.example.app/split_config.fr.apk",
            "org.example.app/base.dm",
            "org.example.app/main.7.org.example.app.obb",
            "org.example.app/patch.7.org.example.app.obb",
        ]
    );
}

#[test]
fn the_name_of_a_file_is_checked_too() {
    let release = release(vec![variant(vec![
        artifact(ArtifactKind::Apk, None),
        artifact(ArtifactKind::SplitApk, Some("../../x")),
        artifact(ArtifactKind::SplitApk, None),
        artifact(ArtifactKind::SplitApk, Some("")),
        artifact(ArtifactKind::DexMetadata, Some("a/b")),
        artifact(ArtifactKind::Obb, Some("main.7.org.example.other.obb")),
        artifact(ArtifactKind::Obb, Some("main.x.org.example.app.obb")),
        artifact(ArtifactKind::Obb, Some("../main.7.org.example.app.obb")),
        artifact(ArtifactKind::Obb, None),
    ])]);

    let paths = paths("x", &release);

    let start = |at: usize| paths[at].split('~').next().unwrap();
    assert_eq!(start(1), "x/split_.._.._x");
    assert_eq!(paths[2], "x/split_unknown_2.apk");
    assert_eq!(paths[3], "x/split_unknown_3.apk");
    assert_eq!(start(4), "x/split_a_b");
    assert_eq!(paths[5], "x/main.7.org.example.other.obb");
    assert_eq!(paths[6], "x/main.x.org.example.app.obb");
    assert_eq!(start(7), "x/_._main.7.org.example.app");
    assert_eq!(paths[8], "x/unknown_8.obb");
}

#[test]
fn builds_with_the_same_values_get_different_names() {
    let with_md5 = |byte| {
        let mut apk = artifact(ArtifactKind::Apk, None);
        apk.checksums = vec![Checksum::Md5([byte; 16])];
        variant(vec![apk])
    };
    let mut other_abi = with_md5(1);
    other_abi.abis = vec![Abi::X86];
    let xapk = variant(vec![artifact(ArtifactKind::Xapk, None)]);
    let mut all = release(vec![with_md5(1), with_md5(2), other_abi, xapk]);
    let all_paths = paths(FilenameTemplate::DEFAULT, &all);

    assert_eq!(all_paths.iter().collect::<HashSet<_>>().len(), 4);
    for path in &all_paths[..2] {
        assert!(
            path.starts_with("org.example.app-1.2-7-arm64-v8a-f-droid~"),
            "{path}"
        );
    }
    assert_eq!(all_paths[2], "org.example.app-1.2-7-x86-f-droid.apk");
    assert_eq!(all_paths[3], "org.example.app-1.2-7-arm64-v8a-f-droid.xapk");

    // Neither the order nor the address matters.
    all.variants.swap(0, 1);
    all.variants[0].artifacts[0].url = DownloadUrl::parse("https://example.com/?token=1").unwrap();
    let swapped = paths(FilenameTemplate::DEFAULT, &all);
    assert_eq!(swapped[..2], [all_paths[1].clone(), all_paths[0].clone()]);

    // With a template that has only the package, all builds are the same except the XAPK.
    let short = paths("{package}", &all);
    assert_eq!(short[..3].iter().filter(|it| it.contains('~')).count(), 3);
    assert_eq!(short[3], "org.example.app.xapk");
}
