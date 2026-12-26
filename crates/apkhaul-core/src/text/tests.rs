use super::{cleaned, is_printable};

#[test]
fn printable_characters_stand_only_for_themselves() {
    for char in ['a', ' ', 'ä', '正', '\u{301}', '😀'] {
        assert!(is_printable(char), "{char:?}");
    }
    for char in [
        '\0', '\n', '\u{1b}', '\u{7f}', '\u{9b}', '\u{200b}', '\u{202e}', '\u{2066}', '\u{feff}',
    ] {
        assert!(!is_printable(char), "{char:?}");
    }
}

#[test]
fn cleaned_text_is_one_line_that_shows_everything_it_has() {
    let hidden: String = "obey".chars().map(tag).collect();
    for (text, expected) in [
        ("Größe 正 😀", "Größe 正 😀"),
        ("  a \t\r\n b\u{a0}\u{2028}\u{3000}c ", "a b c"),
        ("a\u{1b}[31m\0b\u{9b}", "a[31mb"),
        ("a\u{202e}b\u{200b}c\u{2066}\u{feff}", "abc"),
        ("a \u{200b} b", "a b"),
        ("\u{200b}\n\u{7f}", ""),
        (
            "a\u{2800}\u{2800}b\u{3164}\u{115f}\u{1160}\u{ffa0}c",
            "a b c",
        ),
        ("❤\u{fe0f}\u{ad}\u{34f}\u{180e}\u{fff0}a\u{e0100}", "❤a"),
        ("a\u{17b4}b\u{1bca0}c\u{1d173}d", "abcd"),
        (&format!("App{hidden}"), "App"),
    ] {
        assert_eq!(cleaned(text), expected, "{text:?}");
    }
}

/// The invisible twin of an ASCII character.
fn tag(char: char) -> char {
    char::from_u32(0xe0000 + u32::from(char)).unwrap()
}
