use std::io::{self, Read};
use std::path::Path;

use super::{BatchFormat, CsvColumns, MAX_FILE, PackageSpec, read_batch};
use crate::Error;
use crate::model::{Abi, VersionQuery};
use crate::resolver::SignerPin;

const SIGNER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn columns() -> CsvColumns {
    CsvColumns {
        package: "package".into(),
        version: None,
    }
}

fn read_with(
    text: impl AsRef<[u8]>,
    format: BatchFormat,
    columns: &CsvColumns,
) -> Result<Vec<PackageSpec>, String> {
    read_batch("list", text.as_ref(), format, columns).map_err(|error| match error {
        Error::Parse(message) => message,
        other => panic!("expected Parse, got {other:?}"),
    })
}

fn read(text: impl AsRef<[u8]>, format: BatchFormat) -> Result<Vec<PackageSpec>, String> {
    read_with(text, format, &columns())
}

fn specs(texts: &[&str]) -> Vec<PackageSpec> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

#[test]
fn a_package_can_have_a_version_name_or_code() {
    let version = |text: &str| text.parse::<PackageSpec>().unwrap().version;

    assert_eq!(version("org.example.app"), VersionQuery::Latest);
    for name in ["1.2.3", "1.0 beta", "1.0@home", "codec:1", "latest"] {
        assert_eq!(
            version(&format!("org.example.app@{name}")),
            VersionQuery::VersionName(name.into())
        );
    }
    assert_eq!(
        version("org.example.app@code:9223372036854775807"),
        VersionQuery::VersionCode(i64::MAX)
    );
}

#[test]
fn a_package_is_shown_as_it_is_written() {
    for text in [
        "org.example.app",
        "org.example.app@1.0 beta",
        "org.example.app@code:7",
    ] {
        assert_eq!(specs(&[text])[0].to_string(), text);
    }
}

#[test]
fn a_malformed_package_is_rejected() {
    for (text, message) in [
        ("example", "invalid package ID \"example\""),
        ("@1.0", "invalid package ID \"\""),
        ("org.example.app@", "the version is empty"),
        ("org.example.app@code:", "invalid versionCode in \"code:\""),
        (
            "org.example.app@code:-1",
            "invalid versionCode in \"code:-1\"",
        ),
        (
            "org.example.app@code:+1",
            "invalid versionCode in \"code:+1\"",
        ),
        (
            "org.example.app@code:1.2",
            "invalid versionCode in \"code:1.2\"",
        ),
        (
            "org.example.app@code:9223372036854775808",
            "invalid versionCode in \"code:9223372036854775808\"",
        ),
    ] {
        let error = text.parse::<PackageSpec>().unwrap_err();
        assert_eq!(error.to_string(), message, "{text}");
    }
}

#[test]
fn the_extension_names_the_format() {
    for (file, format) in [
        ("list.csv", BatchFormat::Csv),
        ("LIST.CSV", BatchFormat::Csv),
        ("dir.csv/list.toml", BatchFormat::Toml),
        ("list.txt", BatchFormat::Plain),
        ("csv", BatchFormat::Plain),
        ("-", BatchFormat::Plain),
    ] {
        assert_eq!(BatchFormat::of_file(Path::new(file)), format, "{file}");
    }
}

#[test]
fn a_plain_list_can_have_comments() {
    let text =
        "# apps\n\norg.example.a\n  org.example.b@1.0 # pinned\n\t# more\norg.example.c@1#2\n";

    assert_eq!(
        read(text, BatchFormat::Plain).unwrap(),
        specs(&["org.example.a", "org.example.b@1.0", "org.example.c@1#2"])
    );
}

#[test]
fn a_file_from_windows_is_the_same() {
    for (format, text) in [
        (BatchFormat::Plain, "org.example.a@1.0\norg.example.b\n"),
        (
            BatchFormat::Csv,
            "package,version\norg.example.a,1.0\norg.example.b,\n",
        ),
        (
            BatchFormat::Toml,
            "[[package]]\nid = \"org.example.a\"\nversion = \"1.0\"\n[[package]]\nid = \"org.example.b\"\n",
        ),
    ] {
        let windows = format!("\u{feff}{}", text.replace('\n', "\r\n"));
        assert_eq!(
            read(windows, format).unwrap(),
            specs(&["org.example.a@1.0", "org.example.b"]),
            "{format:?}"
        );
    }
}

#[test]
fn an_error_in_a_plain_list_names_the_line() {
    let error = read("org.example.a\r\n\r\nexample\r\n", BatchFormat::Plain).unwrap_err();

    assert_eq!(error, "list: line 3: invalid package ID \"example\"");
}

#[test]
fn csv_follows_rfc_4180() {
    let text = "name,Version,PACKAGE\n\
                \"An app, \"\"quoted\"\"\n on two lines\",\"1.0, beta\",org.example.a\n\
                Other, code:7 , org.example.b \n\
                Third,,org.example.c\n";

    assert_eq!(
        read(text, BatchFormat::Csv).unwrap(),
        specs(&[
            "org.example.a@1.0, beta",
            "org.example.b@code:7",
            "org.example.c"
        ])
    );
}

#[test]
fn csv_can_have_any_line_breaks_and_empty_lines() {
    for text in [
        "package,version\norg.example.a,1\norg.example.b,",
        "\n\npackage,version\n\norg.example.a,1\n  \norg.example.b,\n\n",
        "package,version\rorg.example.a,1\rorg.example.b,\r",
        "package,version\r\norg.example.a,\"1\"\r\n\r\norg.example.b,\"\"\r\n",
    ] {
        assert_eq!(
            read(text, BatchFormat::Csv).unwrap(),
            specs(&["org.example.a@1", "org.example.b"]),
            "{text:?}"
        );
    }
}

#[test]
fn csv_columns_can_have_other_names() {
    let text = "app,package,release\norg.example.a,other,2.0\n";
    let named = CsvColumns {
        package: "app".into(),
        version: Some("release".into()),
    };

    assert_eq!(
        read_with(text, BatchFormat::Csv, &named).unwrap(),
        specs(&["org.example.a@2.0"])
    );
}

#[test]
fn malformed_csv_is_an_error_with_the_line() {
    for (text, message) in [
        ("org.example.a\n", "line 1: no column is called \"package\""),
        (
            "package;version\n",
            "line 1: no column is called \"package\"",
        ),
        (
            "package,Package\n",
            "line 1: two columns are called \"package\"",
        ),
        (
            "package,version,version\n",
            "line 1: two columns are called \"version\"",
        ),
        (
            "package,version\norg.example.a,1\norg.example.b\n",
            "line 3: the number of fields is 1, but 2 in the header",
        ),
        (
            "package,note\norg.example.a,\"1\n2\"\nexample,\n",
            "line 4: invalid package ID \"example\"",
        ),
        (
            "package,version\norg.example.a,code:x\n",
            "line 2: invalid versionCode in \"code:x\"",
        ),
        // Each of these quotes could hide the packages after it.
        (
            "package,note\norg.example.a,\"b\norg.example.b,\norg.example.c,\n",
            "line 2: the quote is never closed",
        ),
        (
            "package,note\norg.example.a,\"b\norg.example.b,\"c\n",
            "line 3: there is text after a closing quote",
        ),
        (
            "package,note\norg.example.a,\"b\" \n",
            "line 2: there is text after a closing quote",
        ),
        (
            "package,note\norg.example.a, \"b\norg.example.b,c\"\n",
            "line 2: there is a quote in a field that doesn't start with one",
        ),
        (
            "\r\npackage\r\n\r\norg.example.a\r\n \r\nexample\r\n",
            "line 6: invalid package ID \"example\"",
        ),
        (
            "package,note\r\norg.example.a,\"1\r\n2\"\r\norg.example.b\r\n",
            "line 4: the number of fields is 1, but 2 in the header",
        ),
    ] {
        let error = read(text, BatchFormat::Csv).unwrap_err();
        assert_eq!(error, format!("list: {message}"), "{text:?}");
    }
}

#[test]
fn a_named_version_column_has_to_exist() {
    let named = CsvColumns {
        version: Some("release".into()),
        ..columns()
    };

    let error = read_with("package\norg.example.a\n", BatchFormat::Csv, &named).unwrap_err();

    assert_eq!(error, "list: line 1: no column is called \"release\"");
}

#[test]
fn toml_has_options_for_each_package() {
    let other = ["AB"; 32].join(":");
    let text = format!(
        "[[package]]\n\
         id = \"org.example.a\"\n\
         version = \"code:5\"\n\
         sources = [\"f-droid\", \"aptoide\"]\n\
         abis = [\"arm64-v8a\", \"x86_64\"]\n\
         expected_signer = \"{SIGNER}\"\n\
         [[package]]\n\
         id = \"org.example.b\"\n\
         version_code = 7\n\
         abis = []\n\
         expected_signer = [\"{SIGNER}\", \"{other}\"]\n"
    );

    let packages = read(text, BatchFormat::Toml).unwrap();

    assert_eq!(
        packages,
        [
            PackageSpec {
                sources: Some(vec!["f-droid".into(), "aptoide".into()]),
                abis: Some(vec![Abi::Arm64V8a, Abi::X86_64]),
                signers: Some(SignerPin::new([SIGNER]).unwrap()),
                ..specs(&["org.example.a@code:5"]).remove(0)
            },
            PackageSpec {
                abis: Some(Vec::new()),
                signers: Some(SignerPin::new([SIGNER, &other]).unwrap()),
                ..specs(&["org.example.b@code:7"]).remove(0)
            },
        ]
    );
}

#[test]
fn malformed_toml_is_an_error_with_the_line() {
    for (option, message) in [
        (
            "versoin = \"1\"",
            "line 5: unknown field `versoin`, expected one of",
        ),
        ("version = \"\"", "line 5: the version is empty"),
        (
            "version = 1.0",
            "line 5: invalid type: floating point `1.0`",
        ),
        ("version_code = -1", "line 3: the version_code is negative"),
        ("version_code = \"7\"", "line 5: invalid type: string \"7\""),
        (
            "version = \"1\"\nversion_code = 1",
            "line 3: the package has both a version and a version_code",
        ),
        (
            "sources = []",
            "line 3: the package has an empty list of sources",
        ),
        ("abis = [\"arm\"]", "line 5: unknown ABI \"arm\""),
        (
            "expected_signer = \"abc\"",
            "line 5: the expected signer is not a sha256 digest: \"abc\"",
        ),
        (
            "expected_signer = []",
            "line 5: no expected signer is named",
        ),
        (
            "expected_signer = 1",
            "line 5: expected a string or a list of strings",
        ),
        ("id = \"org.example.b\"", "line 5: duplicate key"),
        ("version", "line 5: "),
    ] {
        let text = format!("# apps\n\n[[package]]\nid = \"org.example.a\"\n{option}\n");
        let error = read(text, BatchFormat::Toml).unwrap_err();
        let expected = format!("list: {message}");
        assert!(error.starts_with(&expected), "{option}: {error}");
    }
}

#[test]
fn a_toml_package_needs_an_id_and_the_right_table() {
    let error = read("\n[[package]]\nversion = \"1\"\n", BatchFormat::Toml).unwrap_err();
    assert_eq!(error, "list: line 2: missing field `id`");

    let error = read("[[packages]]\nid = \"org.example.a\"\n", BatchFormat::Toml).unwrap_err();
    assert!(
        error.starts_with("list: line 1: unknown field `packages`"),
        "{error}"
    );
}

#[test]
fn a_file_without_packages_is_an_error() {
    for (format, text) in [
        (BatchFormat::Plain, "# nothing\n"),
        (BatchFormat::Csv, "package\n"),
        (BatchFormat::Toml, ""),
    ] {
        let error = read(text, format).unwrap_err();
        assert_eq!(error, "list: there are no packages in it", "{format:?}");
    }
}

#[test]
fn a_file_in_another_encoding_is_an_error() {
    let utf16: Vec<_> = "\u{feff}org.example.a"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();

    let error = read(utf16, BatchFormat::Plain).unwrap_err();

    assert_eq!(error, "list: it isn't valid UTF-8");
}

#[test]
fn the_length_of_a_file_is_limited() {
    let spaces = |len: usize| io::repeat(b' ').take(len as u64);
    let read = |len| {
        let error = read_batch("list", spaces(len), BatchFormat::Plain, &columns());
        error.unwrap_err().to_string()
    };

    assert_eq!(read(MAX_FILE), "list: there are no packages in it");
    assert_eq!(
        read(usize::MAX),
        format!("list: it is longer than {MAX_FILE} bytes")
    );
}

#[test]
fn an_unreadable_file_is_an_io_error() {
    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("broken"))
        }
    }

    let error = read_batch("list", Broken, BatchFormat::Plain, &columns()).unwrap_err();

    assert!(matches!(&error, Error::Io { context, .. } if context == "can't read list"));
}
