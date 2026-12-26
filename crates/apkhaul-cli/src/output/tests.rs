use serde::{Serialize, Serializer, ser::Error as _};

use super::{Exit, Failure, Format, Text, json, printable};

struct Broken;

impl Serialize for Broken {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(S::Error::custom("broken"))
    }
}

impl Text for Broken {
    fn lines(&self) -> Vec<String> {
        Vec::new()
    }
}

#[test]
fn text_is_shown_without_control_characters() {
    assert_eq!(printable("Größe 正 😀"), "Größe 正 😀");
    assert_eq!(
        printable("a\u{1b}[31m\r\n\tb\u{85}"),
        "a\u{fffd}[31m\u{fffd}\u{fffd}\u{fffd}b\u{fffd}"
    );
}

#[test]
fn json_escapes_control_characters_and_keeps_the_value() {
    let text = "a\"\\\u{1b}\n\u{7f}\u{9b}\u{202e}ä😀";

    let json = json(&text).unwrap();

    assert_eq!(json, "\"a\\\"\\\\\\u001b\\n\\u007f\\u009b\\u202eä😀\"\n");
    assert_eq!(serde_json::from_str::<String>(&json).unwrap(), text);
}

#[test]
fn a_result_that_is_not_json_is_a_failure() {
    let failure = Format::Json.print(&Broken).unwrap_err();

    assert_eq!(failure.exit, Exit::Fatal);
    assert_eq!(failure.message, "can't write to stdout: broken");
}

#[test]
fn a_failure_has_the_message_of_all_sources() {
    let source = std::io::Error::other("no space");
    let context = "can't write a.apk".to_owned();
    let failure = Failure::from(apkhaul_core::Error::Io { context, source });

    assert_eq!(
        json(&failure).unwrap(),
        "{\"kind\":\"io\",\"message\":\"can't write a.apk: no space\"}\n"
    );
    assert_eq!(failure.exit, Exit::Fatal);
    assert_eq!(failure.rejected().exit, Exit::Rejected);
}
