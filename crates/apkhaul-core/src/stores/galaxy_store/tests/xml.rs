use crate::stores::galaxy_store::xml::Elements;
use crate::{Error, Result};

fn read(xml: &str) -> Result<Vec<(String, String)>> {
    let elements = Elements::read(xml.as_bytes(), "result")?;
    // The names in the tests are single letters.
    let names = ('a'..='z').map(String::from);
    let texts = names.filter_map(|name| {
        let text = elements.get(&name)?.to_owned();
        Some((name, text))
    });
    Ok(texts.collect())
}

#[track_caller]
fn assert_rejected(xml: &str, reason: &str) {
    match read(xml) {
        Err(Error::Parse(message)) => {
            assert!(message.contains(reason), "{xml:?}: {message}");
            assert!(!message.contains("secret"), "{message}");
        }
        result => panic!("{xml:?}: {result:?}"),
    }
}

/// Text of the only element.
fn text(text: &str) -> String {
    let elements = read(&format!("<result><a>{text}</a></result>")).unwrap();
    let [(name, text)] = &elements[..] else {
        panic!("{elements:?}");
    };
    assert_eq!(name, "a");
    text.clone()
}

#[test]
fn list_of_elements_is_read() {
    let xml = "<?xml version='1.0' encoding='UTF-8'?>\r\n <result>\n\t<a>1</a><b/>\
               <c></c><d> x\n</d></result>\n";

    let expected = [("a", "1"), ("b", ""), ("c", ""), ("d", " x\n")];
    let expected = expected.map(|(name, text)| (name.to_owned(), text.to_owned()));
    assert_eq!(read(xml).unwrap(), expected);
    assert_eq!(read("<result></result>").unwrap(), []);

    let elements = Elements::read(b"<result><a>1</a></result>", "result").unwrap();
    assert_eq!(elements.get("b"), None);
}

#[test]
fn names_can_have_more_than_letters() {
    for name in ["versionName2", "min_sdk", "_id", "min-sdk", "min.sdk"] {
        let xml = format!("<result><{name}>1</{name}></result>");
        let elements = Elements::read(xml.as_bytes(), "result").unwrap();
        assert_eq!(elements.get(name), Some("1"), "{name}");
    }
}

#[test]
fn references_and_cdata_become_text() {
    for (xml, expected) in [
        ("&lt;&gt;&amp;&quot;&apos;", "<>&\"'"),
        ("&#65;&#x42;&#x20ac;", "AB€"),
        ("&amp;lt;", "&lt;"),
        ("a<![CDATA[<b>&amp;</b>]]>c", "a<b>&amp;</b>c"),
        ("<![CDATA[]]>", ""),
        ("<![CDATA[]]]]><![CDATA[>]]>", "]]>"),
        ("三星笔记", "三星笔记"),
    ] {
        assert_eq!(text(xml), expected, "{xml}");
    }
}

#[test]
fn anything_but_a_flat_list_is_rejected() {
    for (xml, reason) in [
        ("", "a tag is missing"),
        ("secret", "a tag is missing"),
        ("<html></html>", "isn't the expected element"),
        ("<result/>", "isn't the expected element"),
        ("</result>", "isn't the expected element"),
        ("<?xml version='1.0'", "the end is missing"),
        ("<?pi?><result></result>", "isn't the name of an element"),
        (
            "<!DOCTYPE result [<!ENTITY a 'secret'>]><result></result>",
            "isn't the name of an element",
        ),
        (
            "<result><!-- secret --></result>",
            "isn't the name of an element",
        ),
        ("<result>secret</result>", "a tag is missing"),
        ("<result><a>1</a>", "a tag is missing"),
        ("<result></a></result>", "wasn't open"),
        ("<result><a>1</b></result>", "more than text"),
        ("<result><a>1<b>2</b></a></result>", "more than text"),
        ("<result><a>1<b/></a></result>", "more than text"),
        ("<result><a>1<!-- secret --></a></result>", "isn't the name"),
        ("<result><a>secret", "end of an element is missing"),
        ("<result><a><![CDATA[secret</a></result>", "end is missing"),
        ("<result><a b='secret'>1</a></result>", "more than a name"),
        ("<result><a >1</a></result>", "more than a name"),
        ("<result><a>1</a/></result>", "more than a name"),
        ("<result>< a>1</a></result>", "isn't the name"),
        ("<result><>1</></result>", "isn't the name"),
        ("<result><ü>1</ü></result>", "isn't the name"),
        ("<result><a:b>1</a:b></result>", "more than a name"),
        ("<result><a>1</a><a>secret</a></result>", "there already"),
        ("<result><a/><a/></result>", "there already"),
        ("<result></result><result></result>", "follows the last"),
        ("<result></result>secret", "follows the last"),
    ] {
        assert_rejected(xml, reason);
    }
    let latin1 = Elements::read(b"<result><a>\xe9</a></result>", "result");
    assert!(latin1.unwrap_err().to_string().contains("UTF-8"));
}

#[test]
fn unknown_references_and_control_characters_are_rejected() {
    for reference in [
        "&secret;",
        "&;",
        "&#;",
        "&#x;",
        "&#+65;",
        "&#x+41;",
        "&#-1;",
        "&#xD800;",
        "&#x110000;",
        "&#99999999999;",
        "&#X41;",
        "&AMP;",
    ] {
        let xml = format!("<result><a>{reference}</a></result>");
        assert_rejected(&xml, "character is unknown");
    }
    assert_rejected("<result><a>secret & more</a></result>", "end is missing");
    for text in ["\0", "&#0;", "&#27;[2J", "<![CDATA[\u{7}]]>", "\u{9b}"] {
        let xml = format!("<result><a>{text}</a></result>");
        assert_rejected(&xml, "control characters");
    }
}

#[test]
fn sizes_are_limited() {
    let list = |count: usize| {
        let elements = (0..count).map(|number| format!("<a{number}/>"));
        format!("<result>{}</result>", elements.collect::<String>())
    };
    read(&list(64)).unwrap();
    assert_rejected(&list(65), "too many elements");

    assert_eq!(text(&"x".repeat(16 << 10)).len(), 16 << 10);
    for long in ["x", "&#120;", "<![CDATA[x]]>"] {
        let xml = format!("<result><a>{}</a></result>", long.repeat((16 << 10) + 1));
        assert_rejected(&xml, "too long");
    }

    let name = |len: usize| format!("<result><{0}>1</{0}></result>", "n".repeat(len));
    read(&name(64)).unwrap();
    assert_rejected(&name(65), "isn't the name");
}
