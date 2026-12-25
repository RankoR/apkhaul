use super::{file_with, open};
use crate::archive::file::{Archive, MAX_UNPACKED, Section};
use crate::archive::zip::{End, MAX_TAIL};
use crate::tests::zip::{Zip, deflate};
use crate::{Error, Result};

const LEN: usize = 200_000;

fn sample() -> Zip {
    Zip::new()
        .stored("stored", "abc")
        .deflated("deflated", vec![b'x'; LEN])
        .stored("empty", "")
}

fn read(archive: &[u8], name: &str) -> Result<Vec<u8>> {
    let archive = open(archive)?;
    archive.read(archive.entry(name).unwrap(), LEN as u64)
}

fn assert_malformed<T: std::fmt::Debug>(result: Result<T>, what: &str) {
    assert!(matches!(result, Err(Error::Parse(_))), "{what}: {result:?}");
}

/// Replaces bytes, counted from the end if the position is negative.
fn patched(archive: &[u8], position: isize, bytes: &[u8]) -> Vec<u8> {
    let mut archive = archive.to_vec();
    let start = if position < 0 {
        archive.len() - position.unsigned_abs()
    } else {
        position.unsigned_abs()
    };
    archive[start..start + bytes.len()].copy_from_slice(bytes);
    archive
}

/// Offset of the entry with this number in the central directory of a small archive.
fn listed(archive: &[u8], number: usize) -> isize {
    let mut found = archive.windows(4).enumerate();
    let mut found = found.by_ref().filter(|(_, bytes)| *bytes == b"PK\x01\x02");
    found.nth(number).unwrap().0.cast_signed()
}

#[test]
fn files_are_unpacked() {
    let with_long_comment = sample().comment(vec![b'c'; 0xffff]);
    // The comment may contain what looks like the end of an archive.
    let with_confusing_comment = sample().comment([&b"PK\x05\x06"[..], &[0; 30]].concat());
    for zip in [
        sample(),
        sample().zip64(),
        with_long_comment,
        with_confusing_comment,
    ] {
        let archive = zip.build();

        let names: Vec<_> = open(&archive)
            .unwrap()
            .entries()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        assert_eq!(names, ["stored", "deflated", "empty"]);
        assert_eq!(read(&archive, "stored").unwrap(), b"abc");
        assert_eq!(read(&archive, "deflated").unwrap(), vec![b'x'; LEN]);
        assert_eq!(read(&archive, "empty").unwrap(), b"");
    }
    assert!(open(&Zip::new().build()).unwrap().entries().is_empty());
}

#[test]
fn truncated_archive_is_an_error() {
    let archive = Zip::new().stored("a", "abc").zip64().build();
    for len in 0..archive.len() {
        assert_malformed(open(&archive[..len]), &len.to_string());
    }
    assert_malformed(open(b"<html>"), "not an archive");
}

#[test]
fn no_changed_byte_causes_a_panic() {
    let zip = Zip::new().stored("a", "abc").deflated("b", "abcabcabcabc");
    for archive in [zip.build(), zip.zip64().build()] {
        for position in 0..archive.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let damaged = patched(&archive, position.cast_signed(), &[value]);
                if let Ok(archive) = open(&damaged) {
                    for entry in archive.entries() {
                        if let Ok(content) = archive.read(entry, 100) {
                            assert!(content == b"abc" || content == b"abcabcabcabc");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn central_directory_must_be_within_the_archive() {
    let archive = sample().build();
    let max = u32::MAX.to_le_bytes();
    for (position, value, what) in [
        (-6, &max[..], "offset"),
        (-10, &max, "size"),
        (-6, &1_000_000_u32.to_le_bytes(), "offset after the end"),
        (-10, &1_000_000_u32.to_le_bytes(), "size beyond the end"),
        (-12, &[2, 0], "fewer entries"),
        (-12, &[4, 0], "more entries"),
        (-12, &[0xff, 0xff], "many more entries"),
    ] {
        assert_malformed(open(&patched(&archive, position, value)), what);
    }
}

#[test]
fn malformed_central_directory_is_an_error() {
    for zip in [sample(), sample().zip64()] {
        // Only the last bytes of the archive change, so the entries keep their places.
        let archive = zip.build();
        let end = open(&archive).unwrap().end().clone();
        let start = usize::try_from(end.directory.start).unwrap();
        let stop = usize::try_from(end.directory.end).unwrap();
        for len in 0..stop - start {
            let entries = end.entries(&archive[start..start + len]);
            assert_malformed(entries, &len.to_string());
        }
        let longer = [&archive[start..stop], &[0]].concat();
        assert_malformed(end.entries(&longer), "more than the entries");
    }
}

#[test]
fn malformed_extra_field_is_an_error() {
    let archive = Zip::new().stored("a", "abc").zip64().build();
    let entry = listed(&archive, 0);
    // The first field has one byte, and the second one three numbers. What no longer belongs to
    // them counts as a part of the comment.
    for len in 0..5 + 4 + 24 {
        let comment = 3 + 5 + 4 + 24 - len;
        let damaged = patched(&archive, entry + 30, &[len as u8, 0, comment as u8, 0]);
        // Without the field, the sizes are what an ordinary archive can't have.
        assert!(read(&damaged, "a").is_err(), "{len}");
    }
    // A field that is too short for all numbers
    for len in [0, 7, 8, 16, 23] {
        let damaged = patched(&archive, entry + 46 + 1 + 5 + 2, &[len, 0]);
        assert_malformed(open(&damaged), &len.to_string());
    }
}

#[test]
fn file_that_becomes_shorter_is_an_error() {
    let file = file_with(&sample().build());
    let section = Section::open(file.path()).unwrap();
    let archive = Archive::open(section.clone(), &mut { MAX_UNPACKED }).unwrap();
    file.as_file().set_len(50).unwrap();

    let blocks = section.for_each_block(10, |_| ());
    let opened = Archive::open(section, &mut { MAX_UNPACKED }).map(drop);
    let unpacked = archive.read(archive.entry("deflated").unwrap(), LEN as u64);
    for result in [blocks, opened, unpacked.map(drop)] {
        assert!(
            matches!(result, Err(Error::Io { .. } | Error::Parse(_))),
            "{result:?}"
        );
    }
}

#[test]
fn zip64_values_must_be_possible() {
    let archive = sample().zip64().build();
    let locator = -(22 + 20);
    let record = locator - 56;
    let max = &u64::MAX.to_le_bytes()[..];
    let start = archive.len() as u64 - (22 + 20 + 56);
    let place = |shift: u64| (start + shift).to_le_bytes();
    for (position, value, what) in [
        (locator + 8, max, "place of the record"),
        (locator + 8, &[0; 8], "record that isn't at the end"),
        (locator + 8, &place(1), "record that begins later"),
        (locator + 8, &place(55), "record that ends too early"),
        (record, b"XX", "signature of the record"),
        (record + 32, max, "number of entries"),
        (record + 40, max, "size of the directory"),
        (record + 48, max, "offset of the directory"),
        (locator, b"XX", "signature of the locator"),
    ] {
        assert_malformed(open(&patched(&archive, position, value)), what);
    }
}

#[test]
fn zip64_record_must_not_contradict_the_other_one() {
    let archive = sample().zip64().build();
    let end = End::find(&archive, archive.len() as u64).unwrap();
    assert!(end.is_zip64);
    let len = (end.directory.end - end.directory.start) as u32;
    let start = end.directory.start as u32;
    let count = 3_u16.to_le_bytes();
    let others = [&len.to_le_bytes()[..], &start.to_le_bytes()].concat();

    let same = patched(&patched(&archive, -12, &count), -10, &others);
    for archive in [
        &patched(&archive, -12, &count),
        &patched(&archive, -10, &others[..4]),
        &patched(&archive, -6, &others[4..]),
        // Nothing refers to the ZIP64 record anymore.
        &same,
    ] {
        let found = End::find(archive, archive.len() as u64).unwrap();
        assert!(found.is_zip64);
        assert_eq!(found.directory, end.directory);
        open(archive).unwrap();
    }
    for (position, value) in [
        (-12, &2_u16.to_le_bytes()[..]),
        (-10, &(len - 1).to_le_bytes()),
        (-6, &(start + 1).to_le_bytes()),
    ] {
        assert_malformed(open(&patched(&archive, position, value)), "contradiction");
    }
    let archive = sample().build();
    assert!(!End::find(&archive, archive.len() as u64).unwrap().is_zip64);
}

#[test]
fn huge_central_directory_is_refused() {
    let archive = Zip::new().zip64().build();
    let size = u64::MAX;
    let record = size - (22 + 20 + 56);
    // The archive would have a directory of 64 MiB and a byte in front of what is read.
    let len = (64 << 20) + 1_u64;
    let mut tail = archive;
    tail[40..48].copy_from_slice(&len.to_le_bytes());
    tail[48..56].copy_from_slice(&(record - len).to_le_bytes());
    tail[56 + 8..56 + 16].copy_from_slice(&record.to_le_bytes());

    let result = End::find(&tail, size);
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

    tail[40..48].copy_from_slice(&(len - 1).to_le_bytes());
    let end = End::find(&tail, size).unwrap();
    assert_eq!(end.directory, record - len..record - 1);
}

#[test]
fn tail_with_everything_is_enough() {
    let zip = Zip::new().stored("a", "abc").zip64();
    let archive = zip.comment(vec![0; 0xffff]).build();
    let tail = &archive[archive.len() - usize::try_from(MAX_TAIL).unwrap()..];

    assert!(tail.starts_with(b"PK\x06\x06"));
    End::find(tail, archive.len() as u64).unwrap();
}

#[test]
fn names_must_be_unique_and_valid() {
    let twice = Zip::new().stored("a", "1").stored("a", "2");
    assert_malformed(open(&twice.build()), "twice");
    let not_text = Zip::new().stored([0xff, 0xfe], "");
    assert_malformed(open(&not_text.build()), "not UTF-8");
}

#[test]
fn data_before_the_archive_is_refused() {
    let archive = sample().build();
    let prefix = b"dex\n035\0";
    let shifted = |position: isize| {
        let position = position.cast_unsigned();
        let offset = u32::from_le_bytes(archive[position..position + 4].try_into().unwrap());
        (offset + prefix.len() as u32).to_le_bytes()
    };
    // All offsets are right, so the archive is valid for programs that begin at its end.
    let mut changed = archive.clone();
    for position in (0..3).map(|number| listed(&archive, number) + 42) {
        changed = patched(&changed, position, &shifted(position));
    }
    let end = archive.len().cast_signed() - 6;
    changed = patched(&changed, end, &shifted(end));
    let changed = [&prefix[..], &changed].concat();
    let found = End::find(&changed, changed.len() as u64).unwrap();
    assert!(changed[usize::try_from(found.directory.start).unwrap()..].starts_with(b"PK\x01\x02"));

    assert_malformed(open(&changed), "code before the archive");
}

#[test]
fn local_header_must_be_the_one_of_the_entry() {
    let archive = sample().build();
    let entry = listed(&archive, 1);
    let mut headers = archive.windows(4).enumerate();
    let local = headers.rfind(|(_, bytes)| *bytes == b"PK\x03\x04");
    // The last file is empty, and the second one is right before it.
    let last = local.unwrap().0;
    let local = headers
        .rfind(|(_, bytes)| *bytes == b"PK\x03\x04")
        .unwrap()
        .0;
    let local = local.cast_signed();
    for (position, value, what) in [
        (local, &b"XX"[..], "signature"),
        (local + 26, &[5, 0], "length of the name"),
        (local + 30, b"x", "name"),
        (local + 28, &[0xff, 0xff], "length of the extra field"),
        (local + 8, &[0], "compression method"),
        (local + 14, &[0; 4], "checksum"),
        (local + 18, &[0; 4], "compressed size there"),
        (local + 22, &[0; 4], "size there"),
        (entry + 42, &[1], "offset of another place"),
        (
            entry + 42,
            &(last as u32).to_le_bytes(),
            "offset of another file",
        ),
        (entry + 42, &u32::MAX.to_le_bytes(), "offset"),
        (entry + 20, &u32::MAX.to_le_bytes(), "compressed size"),
    ] {
        let damaged = patched(&archive, position, value);
        assert_malformed(read(&damaged, "deflated"), what);
    }

    // The header may leave them out if they follow the content or are in a ZIP64 field.
    let sizes_follow = patched(&archive, local + 6, &[8]);
    let sizes_follow = patched(&sizes_follow, local + 14, &[0; 12]);
    let zip64 = patched(&archive, local + 18, &[0xff; 8]);
    for archive in [sizes_follow, zip64] {
        assert_eq!(read(&archive, "deflated").unwrap(), vec![b'x'; LEN]);
    }
}

#[test]
fn unpacked_content_must_be_what_the_archive_says() {
    let content = [b'x'; LEN];
    let deflated = deflate(&content);
    let read = |method, claimed: &[u8], packed: &[u8]| {
        let zip = Zip::new().packed("a", method, claimed, packed.to_vec());
        read(&zip.build(), "a")
    };
    assert_eq!(read(8, &content, &deflated).unwrap(), content);

    for (method, claimed, packed, what) in [
        (0, &b"abc"[..], &b"abd"[..], "changed"),
        (0, b"abc", b"abcd", "longer"),
        (0, b"abc", b"ab", "shorter"),
        (8, b"abc", b"abc", "not compressed"),
        (8, b"x", &deflated, "bomb"),
        (8, &content, &deflate(&content[1..]), "unpacks to less"),
        (8, &content, &deflated[..5], "truncated"),
        (8, &content, &deflate(&[b'y'; LEN]), "other content"),
    ] {
        assert_malformed(read(method, claimed, packed), what);
    }

    let two_sizes = Zip::new().packed("a", 0, "abc", b"ab".to_vec());
    assert_malformed(open(&two_sizes.build()), "two sizes of a stored file");

    let result = read(14, b"abc", b"abc");
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[test]
fn content_must_not_be_shorter_than_the_archive_says() {
    let archive = Zip::new().deflated("a", "abc").build();
    // The size has the same place in both headers, and the checksum stays the right one.
    let size = 4_u32.to_le_bytes();
    let longer = patched(&archive, 22, &size);
    let longer = patched(&longer, listed(&archive, 0) + 24, &size);
    assert_eq!(read(&archive, "a").unwrap(), b"abc");
    assert_malformed(read(&longer, "a"), "less than the size");
}

#[test]
fn unpacking_is_limited() {
    let archive = open(&sample().build()).unwrap();
    let entry = archive.entry("deflated").unwrap();
    let result = archive.read(entry, LEN as u64 - 1);
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

    let archive = Zip::new().deflated("first", "").deflated("second", "");
    let archive = archive.zip64().build();
    // The unpacked size follows the name and the headers of two extra fields.
    let size =
        |number: usize, name: &str| listed(&archive, number) + 46 + name.len().cast_signed() + 9;
    for (first, second) in [((16 << 30) + 1, 0), (u64::MAX, 1), (9 << 30, 9 << 30)] {
        let archive = patched(&archive, size(0, "first"), &u64::to_le_bytes(first));
        let archive = patched(&archive, size(1, "second"), &u64::to_le_bytes(second));
        let result = open(&archive);
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }
}

#[test]
fn archives_share_a_limit() {
    let file = file_with(&sample().build());
    let section = Section::open(file.path()).unwrap();
    let size = 3 + LEN as u64;
    let mut budget = 2 * size + 1;
    for left in [size + 1, 1] {
        Archive::open(section.clone(), &mut budget).unwrap();
        assert_eq!(budget, left);
    }
    let result = Archive::open(section, &mut budget);
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

    // Empty blocks unpack to nothing, but have to be read.
    let blocks = [&[0, 0, 0, 0xff, 0xff].repeat(100)[..], &deflate(b"")].concat();
    let len = blocks.len() as u64;
    let archive = Zip::new().packed("a", 8, "", blocks).build();
    assert_eq!(read(&archive, "a").unwrap(), b"");
    let file = file_with(&archive);
    let section = Section::open(file.path()).unwrap();
    Archive::open(section.clone(), &mut { len }).unwrap();
    let result = Archive::open(section, &mut { len - 1 });
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[test]
fn nested_archives_are_opened() {
    let inner = sample().build();
    let outer = Zip::new()
        .stored("first", "1")
        .stored("stored.zip", &inner)
        .deflated("deflated.zip", &inner);
    let outer = open(&outer.build()).unwrap();

    for name in ["stored.zip", "deflated.zip"] {
        let nested = outer.nested(outer.entry(name).unwrap()).unwrap();
        assert_eq!(nested.read(0..nested.len()).unwrap(), inner, "{name}");
    }

    let archive = Zip::new().stored("stored.zip", &inner).build();
    let content = archive.windows(4).position(|data| data == b"abcP");
    let damaged = open(&patched(&archive, content.unwrap().cast_signed(), b"x")).unwrap();
    let nested = damaged.nested(damaged.entry("stored.zip").unwrap());
    assert_malformed(nested, "checksum of a nested archive");
}

#[test]
fn part_must_be_within_the_section() {
    let file = file_with(b"0123456789");
    let section = Section::open(file.path()).unwrap();
    let part = section.part(2..6).unwrap();

    assert_eq!(part.read(1..4).unwrap(), b"345");
    assert_malformed(part.read(1..5), "beyond the part");
    #[expect(clippy::reversed_empty_ranges, reason = "it must be refused")]
    let reversed = part.read(3..1);
    assert_malformed(reversed, "reversed");
    assert_malformed(part.read(0..u64::MAX), "overflow");
}
