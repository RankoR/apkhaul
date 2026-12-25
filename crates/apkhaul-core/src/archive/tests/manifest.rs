use crate::archive::manifest::Manifest;
use crate::tests::apk::{VERSION_CODE, VERSION_CODE_MAJOR, VERSION_NAME, Value, manifest, xml};
use crate::{Error, Result};

const PACKAGE: (u32, &str, Value<'_>) = (0, "package", Value::Text("org.example.app"));

fn parse(attributes: &[(u32, &str, Value<'_>)]) -> Result<Manifest> {
    Manifest::parse(&xml("manifest", attributes, true))
}

fn assert_malformed(result: &Result<Manifest>) {
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
}

#[test]
fn both_string_encodings_are_read() {
    let long = "ы".repeat(0x8000) + "🦀";
    for name in ["1.2", "версия 1", "", &long[..200], &long] {
        for utf8 in [true, false] {
            // The format can't hold more in UTF-8.
            if utf8 && name.len() > 0x7fff {
                continue;
            }
            let attributes = [
                (VERSION_NAME, "versionName", Value::Text(name)),
                (VERSION_CODE, "versionCode", Value::Number(7)),
                PACKAGE,
            ];

            let manifest = Manifest::parse(&xml("manifest", &attributes, utf8)).unwrap();

            assert_eq!(manifest.package_id.as_str(), "org.example.app");
            assert_eq!(manifest.version_code, 7);
            assert_eq!(manifest.version_name.as_deref(), Some(name));
            assert_eq!(manifest.split, None);
        }
    }
}

#[test]
fn major_version_code_is_the_upper_half() {
    let code = |major, minor| {
        let attributes = [
            (VERSION_CODE, "versionCode", Value::Number(minor)),
            (VERSION_CODE_MAJOR, "versionCodeMajor", Value::Number(major)),
            PACKAGE,
        ];
        parse(&attributes).unwrap().version_code
    };

    assert_eq!(code(0, u32::MAX), 0xffff_ffff);
    assert_eq!(code(1, 2), 0x1_0000_0002);
    assert_eq!(code(u32::MAX, u32::MAX), -1);
}

#[test]
fn missing_attributes_have_the_defaults_of_android() {
    let manifest = parse(&[PACKAGE]).unwrap();

    assert_eq!((manifest.version_code, manifest.version_name), (0, None));
}

#[test]
fn split_has_a_name() {
    let split = parse(&[PACKAGE, (0, "split", Value::Text("config.en"))]).unwrap();

    assert_eq!(split.split.as_deref(), Some("config.en"));

    // To Android, this is a base APK.
    let base = parse(&[PACKAGE, (0, "split", Value::Text(""))]).unwrap();
    assert_eq!(base.split, None);
}

#[test]
fn resource_as_a_version_name_is_not_resolved() {
    let name = (VERSION_NAME, "versionName", Value::Reference(0x7f01_0001));

    assert_eq!(parse(&[PACKAGE, name]).unwrap().version_name, None);
}

#[test]
fn attributes_go_by_their_id() {
    let attributes = [
        // Android looks only at the ID, so a misleading name must not win.
        (VERSION_CODE, "package", Value::Number(7)),
        (0x0101_0003, "versionCode", Value::Number(8)),
        (0, "versionCode", Value::Number(9)),
        PACKAGE,
    ];

    let manifest = parse(&attributes).unwrap();

    assert_eq!(manifest.package_id.as_str(), "org.example.app");
    assert_eq!(manifest.version_code, 7);
}

#[test]
fn attribute_must_not_be_there_twice() {
    for (id, name, value) in [
        (0, "package", Value::Text("org.example.other")),
        (0, "split", Value::Text("other")),
        (VERSION_CODE, "versionCode", Value::Number(8)),
        (VERSION_CODE_MAJOR, "versionCodeMajor", Value::Number(1)),
        (VERSION_NAME, "versionName", Value::Text("2")),
    ] {
        let mut attributes = vec![(id, name, value); 2];
        if name != "package" {
            attributes.push(PACKAGE);
        }
        assert_malformed(&parse(&attributes));
        attributes.remove(0);
        parse(&attributes).unwrap();
    }
}

#[test]
fn split_goes_by_its_name() {
    // The name has the ID of an attribute of Android. The namespace of the first attribute follows
    // the header of the element.
    let attributes = [(0x0101_0003, "split", Value::Text("config.en")), PACKAGE];
    let mut manifest = xml("manifest", &attributes, true);
    assert_eq!(Manifest::parse(&manifest).unwrap().split, None);
    let namespace = root_of(&manifest) + 36;
    manifest[namespace..namespace + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let found = Manifest::parse(&manifest).unwrap();
    assert_eq!(found.split.as_deref(), Some("config.en"));

    // Android takes a namespace that isn't a string for none.
    manifest[namespace..namespace + 4].copy_from_slice(&1000_u32.to_le_bytes());
    assert_malformed(&Manifest::parse(&manifest));
}

/// Offset of the chunk with the root element.
fn root_of(manifest: &[u8]) -> usize {
    let mut chunks = manifest.windows(4);
    chunks.position(|data| data == [2, 1, 16, 0]).unwrap()
}

#[test]
fn unusable_values_are_errors() {
    assert_malformed(&parse(&[]));
    assert_malformed(&parse(&[(0, "package", Value::Number(1))]));
    assert_malformed(&parse(&[PACKAGE, (0, "split", Value::Number(1))]));
    assert_malformed(&parse(&[
        PACKAGE,
        (VERSION_NAME, "versionName", Value::Number(1)),
    ]));
    assert_malformed(&parse(&[(0, "package", Value::Text("../app"))]));
    let text = (VERSION_CODE, "versionCode", Value::Text("7"));
    assert_malformed(&parse(&[PACKAGE, text]));
    assert_malformed(&Manifest::parse(&xml("resources", &[PACKAGE], true)));
    assert_malformed(&Manifest::parse(b"<manifest package='org.example.app'/>"));
}

#[test]
fn truncated_manifest_is_an_error() {
    let manifest = manifest(None);
    for len in 0..manifest.len() {
        assert_malformed(&Manifest::parse(&manifest[..len]));
    }
}

#[test]
fn no_changed_byte_causes_a_panic() {
    let manifest = manifest(Some("config.en"));
    for position in 0..manifest.len() {
        for value in [0, 0x7f, 0x80, 0xff] {
            let mut damaged = manifest.clone();
            damaged[position] = value;
            // Only the absence of a panic counts: a changed character is no error.
            drop(Manifest::parse(&damaged));
        }
    }
}

#[test]
fn chunk_that_ends_too_early_is_an_error() {
    let manifest = manifest(None);
    let root = root_of(&manifest);
    // The strings are the first chunk.
    for chunk in [8, root] {
        let len = manifest[chunk + 4..chunk + 8].try_into().unwrap();
        for len in 0..u32::from_le_bytes(len) {
            let mut damaged = manifest.clone();
            damaged[chunk + 4..chunk + 8].copy_from_slice(&len.to_le_bytes());
            let result = Manifest::parse(&damaged);
            assert!(
                matches!(result, Err(Error::Parse(_))),
                "{len} at {chunk}: {result:?}"
            );
        }
    }
    // The length of an attribute follows the header of the element, its line and its name.
    for len in 0..20 {
        let mut damaged = manifest.clone();
        damaged[root + 16 + 8 + 2] = len;
        assert_malformed(&Manifest::parse(&damaged));
    }
    // The header of the strings has 28 bytes.
    for len in 0..28 {
        let mut damaged = manifest.clone();
        damaged[10] = len;
        assert_malformed(&Manifest::parse(&damaged));
    }
}

#[test]
fn work_for_a_small_manifest_is_limited() {
    let long = "x".repeat(65_537);
    let name = (VERSION_NAME, "versionName", Value::Text(&long));
    assert_malformed(&Manifest::parse(&xml("manifest", &[PACKAGE, name], false)));

    let unknown = (0, "unknown", Value::Number(1));
    let mut attributes = vec![unknown; 999];
    attributes.push(PACKAGE);
    parse(&attributes).unwrap();
    attributes.push(unknown);
    assert_malformed(&parse(&attributes));
}

#[test]
fn string_must_be_valid_and_within_the_chunk() {
    let attributes = [PACKAGE, (0, "split", Value::Text("\u{444}"))];
    for (utf8, split, invalid) in [
        (true, &[0xd1, 0x84][..], &[0xff, 0xff][..]),
        (false, &[0x44, 0x04], &[0x00, 0xd8]),
    ] {
        let manifest = xml("manifest", &attributes, utf8);
        // It is the last string. Its length comes first.
        let position = manifest.windows(2).rposition(|data| data == split);
        let position = position.unwrap();
        let mut damaged = manifest.clone();
        damaged[position..position + 2].copy_from_slice(invalid);
        assert_malformed(&Manifest::parse(&damaged));

        let lengths: &[&[u8]] = if utf8 {
            &[&[1, 0x7f], &[1, 0xff], &[0x81, 1]]
        } else {
            &[&[0xff, 0x7f], &[0xff, 0xff]]
        };
        for len in lengths {
            let mut damaged = manifest.clone();
            damaged[position - 2..position].copy_from_slice(len);
            assert_malformed(&Manifest::parse(&damaged));
        }
    }
}

#[test]
fn attributes_must_be_in_the_order_of_their_ids() {
    let attributes = [
        (VERSION_CODE, "versionCode", Value::Number(7)),
        (VERSION_NAME, "versionName", Value::Text("1.2")),
        PACKAGE,
    ];
    let manifest = xml("manifest", &attributes, true);
    let first = root_of(&manifest) + 36;
    let in_order = |order: [usize; 3]| {
        let mut changed = manifest.clone();
        for (place, attribute) in order.into_iter().enumerate() {
            let attribute = first + 20 * attribute;
            let place = first + 20 * place;
            changed[place..place + 20].copy_from_slice(&manifest[attribute..attribute + 20]);
        }
        Manifest::parse(&changed)
    };

    // One without an ID may be anywhere.
    for order in [[0, 1, 2], [0, 2, 1], [2, 0, 1]] {
        assert_eq!(in_order(order).unwrap().version_code, 7);
    }
    for order in [[1, 0, 2], [1, 2, 0]] {
        assert_malformed(&in_order(order));
    }
}

#[test]
fn source_of_a_value_must_not_contradict_it() {
    let attributes = [PACKAGE, (0, "split", Value::Text("config.en"))];
    let manifest = xml("manifest", &attributes, true);
    let package = root_of(&manifest) + 36;
    let value = manifest[package + 16..package + 20].to_vec();
    let split = manifest[package + 36..package + 40].to_vec();
    let with_source = |index: &[u8]| {
        let mut manifest = manifest.clone();
        manifest[package + 8..package + 12].copy_from_slice(index);
        Manifest::parse(&manifest)
    };

    let found = with_source(&value).unwrap();
    assert_eq!(found.package_id.as_str(), "org.example.app");
    assert_malformed(&with_source(&split));
    assert_malformed(&with_source(&1000_u32.to_le_bytes()));
}

#[test]
fn string_must_be_one_for_android() {
    for utf8 in [true, false] {
        let manifest = xml("manifest", &[PACKAGE], utf8);
        let patched = |position: usize, value: u32| {
            let mut manifest = manifest.clone();
            manifest[position..position + 4].copy_from_slice(&value.to_le_bytes());
            Manifest::parse(&manifest)
        };
        let number = |position: usize| {
            u32::from_le_bytes(manifest[position..position + 4].try_into().unwrap())
        };
        // The text of the package is the last one of four. Places are from the chunk's beginning.
        let strings = 8;
        let (start, last) = (number(strings + 20), number(strings + 28 + 3 * 4));
        let width = if utf8 { 1 } else { 2 };
        let len = if utf8 { 2 } else { 1 } * width + 15 * width;
        let end = (start + last + len) as usize;

        let mut without_end = manifest.clone();
        without_end[strings + end] = b'x';
        assert_malformed(&Manifest::parse(&without_end));

        // The strings end where the styles begin, but only if there are any.
        let styles = strings + 24;
        patched(styles, 1).unwrap();
        for (begin, is_valid) in [(end + width as usize, true), (end, false), (1, false)] {
            let mut styled = manifest.clone();
            styled[strings + 12] = 1;
            styled[styles..styles + 4].copy_from_slice(&(begin as u32).to_le_bytes());
            let found = Manifest::parse(&styled);
            if is_valid {
                found.unwrap();
            } else {
                assert_malformed(&found);
            }
        }
    }

    // Android would cut these.
    for (id, name, text) in [
        (0, "split", "\0"),
        (0, "split", "config.en\0x"),
        (VERSION_NAME, "versionName", "1.2\0x"),
    ] {
        let attributes = [PACKAGE, (id, name, Value::Text(text))];
        for utf8 in [true, false] {
            assert_malformed(&Manifest::parse(&xml("manifest", &attributes, utf8)));
        }
    }

    // At an odd place, Android would read what is one byte before.
    let package = (0, "package", Value::Text("org.example.ap"));
    let mut odd = xml("manifest", &[package], false);
    let offset = 8 + 28 + 3 * 4;
    let start = u32::from_le_bytes(odd[28..32].try_into().unwrap()) as usize;
    let text = 8 + start + usize::from(odd[offset]);
    // The length, 14 characters, and the zero, moved by a byte. After it is padding.
    odd.copy_within(text..text + 32, text + 1);
    odd[offset] += 1;
    assert_malformed(&Manifest::parse(&odd));
}

#[test]
fn strings_and_resource_ids_must_be_unambiguous() {
    let manifest = manifest(None);
    let end_of = |chunk: usize| {
        let len = manifest[chunk + 4..chunk + 8].try_into().unwrap();
        chunk + u32::from_le_bytes(len) as usize
    };
    let strings = 8;
    let ids = end_of(strings);
    let namespace = end_of(ids);
    let root = end_of(namespace);
    let with = |position: usize, chunk: &[u8]| {
        let mut changed = manifest.clone();
        changed.splice(position..position, chunk.iter().copied());
        let len = changed.len() as u32;
        changed[4..8].copy_from_slice(&len.to_le_bytes());
        Manifest::parse(&changed)
    };

    // A chunk of an unknown type is ignored.
    let unknown = [0x99, 0x01, 8, 0, 8, 0, 0, 0];
    for position in [strings, ids, namespace, root] {
        with(position, &unknown).unwrap();
    }
    for chunk in [&manifest[strings..ids], &manifest[ids..namespace]] {
        for position in [strings, ids, namespace, root] {
            assert_malformed(&with(position, chunk));
        }
    }

    // The only ones come after the document has begun.
    for (first, len) in [(strings, ids - strings), (ids, namespace - ids)] {
        let mut late = manifest.clone();
        late[first..root].rotate_left(len);
        assert_malformed(&Manifest::parse(&late));
    }
}

#[test]
fn contradictory_chunks_are_errors() {
    let manifest = manifest(None);
    // Offsets in the outer chunk and in the string pool, which begins at 8
    for (position, value) in [
        (0, 1_u32),
        (4, 7),
        (4, u32::MAX),
        (8, 0x0004_0001),
        (12, 8),
        (12, u32::MAX),
        (16, u32::MAX),
        (28, 0),
        (28, u32::MAX),
        // Offset of the string "manifest", the fourth one
        (48, u32::MAX),
    ] {
        let mut damaged = manifest.clone();
        damaged[position..position + 4].copy_from_slice(&value.to_le_bytes());
        let result = Manifest::parse(&damaged);
        assert!(
            matches!(result, Err(Error::Parse(_))),
            "{value} at {position}: {result:?}"
        );
    }
}
