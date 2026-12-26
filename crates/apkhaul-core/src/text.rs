//! Text from outside that people get to see.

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
