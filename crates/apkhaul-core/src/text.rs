//! Text from outside.

use std::ops::Range;
use std::path::Path;

use serde::Serializer;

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

/// A text of one line that shows everything it has.
///
/// Characters that look like a space and line breaks become one space, however many there are in a row.
/// All others that aren't [printable](is_printable) or that nobody sees are removed. Those can spell out a
/// text, such as instructions to a language model that reads the output.
pub(crate) fn cleaned(text: &str) -> String {
    let words = text.split(is_blank).map(|word| {
        let shown = word
            .chars()
            .filter(|char| is_printable(*char) && !is_invisible(*char));
        shown.collect::<String>()
    });
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

/// Whether a character looks like a space. For Unicode, the Hangul fillers and the empty Braille pattern
/// aren't spaces.
fn is_blank(char: char) -> bool {
    char.is_whitespace()
        || matches!(
            char,
            '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
        )
}

/// Whether a character has the property `Default_Ignorable_Code_Point` of Unicode 17, except for those that
/// [`is_printable`] or [`is_blank`] knows.
const fn is_invisible(char: char) -> bool {
    matches!(
        char,
        '\u{ad}'
            | '\u{34f}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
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

/// The usual form of a path fails if it isn't Unicode, and then everything around it would be lost too.
pub(crate) fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}
