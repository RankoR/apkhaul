//! Text from outside.

use std::ops::Range;

#[cfg(test)]
mod tests;

/// Whether a character only stands for itself. The others can drive a terminal, start a new line, or
/// change the direction of the text around them, so text from a store must not be printed with them.
#[must_use]
pub fn is_printable(char: char) -> bool {
    !char.is_control()
        && !matches!(
            char,
            '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        )
}

/// Number of the line that a part of a text starts in.
pub(crate) fn line_at(text: &str, span: Option<Range<usize>>) -> u64 {
    let before = span.and_then(|span| text.get(..span.start));
    before.map_or(1, |before| line_breaks(before) + 1)
}

pub(crate) fn line_breaks(text: &str) -> u64 {
    text.matches('\n').count() as u64
}
