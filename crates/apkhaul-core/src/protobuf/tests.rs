use super::{Message, Writer};
use crate::tests::protobuf::{Fields, bytes, varint};
use crate::{Error, Result};

fn reason<T>(result: Result<T>) -> String {
    match result {
        Err(Error::Parse(reason)) => reason,
        Err(error) => panic!("{error:?}"),
        Ok(_) => panic!("the message was read"),
    }
}

#[test]
fn fields_are_found_by_number() {
    let data = Fields::default()
        .number(1, 150)
        .bytes(2, "text")
        .fixed64(3, 1.5)
        .bytes(4, bytes(1, "nested"))
        .number(1000, u64::MAX)
        .encode();
    // A 32-bit number, which no field of the tested answers has
    let data = [data, varint(6 << 3 | 5), vec![0; 4], bytes(2000, "last")].concat();
    let message = Message::new(&data);

    assert_eq!(message.number(1).unwrap(), 150);
    assert_eq!(message.text(2).unwrap(), "text");
    assert_eq!(message.message(4).unwrap().text(1).unwrap(), "nested");
    assert_eq!(message.number(1000).unwrap(), u64::MAX);
    assert_eq!(message.text(2000).unwrap(), "last");
}

#[test]
fn absent_fields_have_the_default_value() {
    let message = Message::new(&[]);

    assert_eq!(message.text(1).unwrap(), "");
    assert_eq!(message.number(1).unwrap(), 0);
    assert_eq!(message.messages(1).count(), 0);
    assert!(reason(message.message(1)).contains("field 1 is missing"));
}

#[test]
fn repeated_messages_are_read_in_order() {
    let data = [
        bytes(1, bytes(2, "a")),
        bytes(3, ""),
        bytes(1, bytes(2, "b")),
    ]
    .concat();

    let texts: Result<Vec<_>> = Message::new(&data)
        .messages(1)
        .map(|message| message?.text(2))
        .collect();

    assert_eq!(texts.unwrap(), ["a", "b"]);
}

#[test]
fn wrong_types_are_errors() {
    let data = Fields::default()
        .number(1, 1)
        .bytes(2, "text")
        .fixed64(3, 1.0)
        .bytes(4, [0xff])
        .encode();
    let message = Message::new(&data);

    for number in [1, 3] {
        assert!(reason(message.text(number)).contains("isn't text"));
        assert!(reason(message.message(number)).contains("isn't a message"));
        let first = message.messages(number).next().unwrap();
        assert!(reason(first).contains("isn't a message"));
    }
    for number in [2, 3] {
        assert!(reason(message.number(number)).contains("isn't an integer"));
    }
    assert!(reason(message.text(4)).contains("isn't valid UTF-8"));
}

#[test]
fn single_field_must_not_be_repeated() {
    let data = [bytes(1, "a"), bytes(1, "b")].concat();
    let message = Message::new(&data);

    assert!(reason(message.text(1)).contains("more than once"));
    assert!(reason(message.message(1)).contains("more than once"));
}

#[test]
fn malformed_data_is_an_error() {
    let too_long = [vec![8], vec![0xff; 9], vec![2]].concat();
    let endless = [vec![8], vec![0x80; 11]].concat();
    for (data, expected) in [
        (vec![0x80], "ends too early"),
        (vec![8], "ends too early"),
        (vec![8, 0x80], "ends too early"),
        (vec![9, 0, 0, 0, 0, 0, 0, 0], "ends too early"),
        (vec![13, 0, 0, 0], "ends too early"),
        (vec![10, 2, 0], "ends too early"),
        (
            [vec![10], varint(u64::MAX), vec![0]].concat(),
            "ends too early",
        ),
        (too_long, "more than 64 bits"),
        (endless, "more than 64 bits"),
        (vec![0, 1], "invalid field number"),
        ([varint(1 << 32), vec![1]].concat(), "invalid field number"),
        (vec![11], "invalid field type"),
        (vec![12], "invalid field type"),
        (vec![14], "invalid field type"),
    ] {
        // The damage is reported even if the field is found before it.
        let data = [bytes(5, "found"), data].concat();
        let message = Message::new(&data);
        for reason in [
            reason(message.text(5)),
            reason(message.number(9)),
            reason(message.message(5)),
            reason(message.messages(9).next().unwrap()),
        ] {
            assert!(reason.contains(expected), "{data:?}: {reason}");
        }
        assert_eq!(message.messages(9).count(), 1);
    }
}

#[test]
fn numbers_with_64_bits_are_read() {
    let data = Fields::default().fixed64(1, 1.5).number(2, 1).encode();
    let message = Message::new(&data);

    assert_eq!(message.fixed64(1).unwrap(), 1.5_f64.to_bits());
    assert_eq!(message.fixed64(3).unwrap(), 0);
    assert!(reason(message.fixed64(2)).contains("isn't a number with 64 bits"));
}

#[test]
fn presence_is_told_apart_from_the_default_value() {
    let fields = Fields::default().number(1, 0).bytes(2, "").fixed64(3, 0.0);
    for number in 1..=3 {
        let data = fields.encode();
        assert!(Message::new(&data).has(number).unwrap());
        let data = fields.clone().without(number).encode();
        assert!(!Message::new(&data).has(number).unwrap());
    }
    let twice = [bytes(1, ""), bytes(1, "")].concat();
    assert!(reason(Message::new(&twice).has(1)).contains("more than once"));
}

#[test]
fn repeated_texts_are_read_in_order() {
    let data = [bytes(1, "a"), bytes(2, "b"), bytes(1, "")].concat();
    let texts: Result<Vec<_>> = Message::new(&data).texts(1).collect();
    assert_eq!(texts.unwrap(), ["a", ""]);

    let data = [bytes(1, [0xff]), varint(1 << 3), varint(0)].concat();
    let texts: Vec<_> = Message::new(&data).texts(1).map(reason).collect();
    assert_eq!(texts.len(), 2);
    assert!(texts[0].contains("isn't valid UTF-8"));
    assert!(texts[1].contains("isn't a message"));
}

fn group(number: u64, content: impl AsRef<[u8]>) -> Vec<u8> {
    let content = content.as_ref();
    let (start, end) = (varint(number << 3 | 3), varint(number << 3 | 4));
    [&start, content, &end].concat()
}

#[test]
fn groups_are_skipped() {
    let content = Fields::default()
        .number(1, 1)
        .bytes(2, "text")
        .fixed64(3, 1.0)
        .bytes(4, group(1, ""))
        .encode();
    let content = [content, varint(5 << 3 | 5), vec![0xff; 4]].concat();
    let nested = group(1000, [group(7, &content), group(1000, &content)].concat());
    let data = [bytes(1, "a"), group(9, ""), nested, bytes(2, "b")].concat();
    let message = Message::new(&data);

    // The fields in a group are not those of the message.
    assert_eq!(message.text(1).unwrap(), "a");
    assert_eq!(message.text(2).unwrap(), "b");
    assert!(!message.has(3).unwrap());
    assert!(message.has(9).unwrap());
    assert!(reason(message.text(9)).contains("isn't text"));
    assert!(reason(message.number(9)).contains("isn't an integer"));
    assert!(reason(message.fixed64(9)).contains("isn't a number with 64 bits"));
    assert!(reason(message.message(9)).contains("isn't a message"));
}

#[test]
fn malformed_groups_are_errors() {
    let start = varint(1 << 3 | 3);
    let end = varint(1 << 3 | 4);
    let without_end = "a group without an end";
    for (data, expected) in [
        (start.clone(), without_end),
        ([&start[..], &bytes(2, "text")].concat(), without_end),
        ([&start[..], &start, &end].concat(), without_end),
        (
            [&start[..], &varint(2 << 3 | 4)].concat(),
            "invalid field type",
        ),
        ([&start[..], &end, &end].concat(), "invalid field type"),
        (
            [&start[..], &[6 | 1 << 3], &end].concat(),
            "invalid field type",
        ),
        ([&start[..], &[0], &end].concat(), "invalid field number"),
        ([&start[..], &[0x80]].concat(), "ends too early"),
        ([&start[..], &[10, 5], &end].concat(), "ends too early"),
    ] {
        let reason = reason(Message::new(&data).has(9));
        assert!(reason.contains(expected), "{data:?}: {reason}");
    }
}

#[test]
fn deeply_nested_groups_do_not_overflow_the_stack() {
    const DEPTH: usize = 1 << 20;
    let has_field = |ends: usize| {
        let (start, end) = (varint(1 << 3 | 3), varint(1 << 3 | 4));
        let data = [start.repeat(DEPTH), end.repeat(ends), bytes(2, "text")].concat();
        let read = move || Message::new(&data).has(2);
        let thread = std::thread::Builder::new().stack_size(64 << 10);
        thread.spawn(read).unwrap().join().unwrap()
    };

    assert!(has_field(DEPTH).unwrap());
    assert!(reason(has_field(DEPTH - 1)).contains("a group without an end"));
}

#[test]
fn written_fields_can_be_read() {
    let mut writer = Writer::default();
    writer.number(1, 0);
    writer.number(15, 127);
    writer.number(16, 128);
    writer.number(17, u64::MAX);
    writer.bytes(18, "text".as_bytes());
    writer.bytes(19, &[0; 300]);
    writer.fixed64(20, 1.5_f64.to_bits());

    let expected = Fields::default()
        .number(1, 0)
        .number(15, 127)
        .number(16, 128)
        .number(17, u64::MAX)
        .bytes(18, "text")
        .bytes(19, [0; 300])
        .fixed64(20, 1.5);
    let data = writer.finish();
    assert_eq!(data, expected.encode());
    assert_eq!(data[..6], [8, 0, 120, 127, 0x80, 0x01]);
    let message = Message::new(&data);
    assert_eq!(message.number(17).unwrap(), u64::MAX);
    assert_eq!(message.text(18).unwrap(), "text");
}
