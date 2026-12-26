use super::is_printable;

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
