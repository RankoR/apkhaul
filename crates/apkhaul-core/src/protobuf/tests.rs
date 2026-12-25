use super::Message;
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
