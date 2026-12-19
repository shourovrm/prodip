//! How many terminal columns text takes. Wide characters (Chinese, Korean,
//! many emoji) take two; combining marks take none. A small table instead of
//! a Unicode crate: it covers the scripts Prodip's users write in.

/// The columns one character takes.
#[must_use]
pub fn char_width(character: char) -> usize {
    match u32::from(character) {
        0x0300..=0x036F
        | 0x0981
        | 0x09BC
        | 0x09C1..=0x09C4
        | 0x09CD
        | 0x09E2..=0x09E3
        | 0x200B..=0x200F
        | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// The columns a string takes.
#[must_use]
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_characters_take_two_columns_and_marks_none() {
        assert_eq!(display_width("a你"), 3);
        assert_eq!(display_width("abc"), 3);
        assert_eq!(char_width('\u{0301}'), 0);
        assert_eq!(char_width('😀'), 2);
    }
}
