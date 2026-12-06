//! ECMA-262 lexical character classes over Unicode scalar values.
//! An unpaired surrogate belongs to none of these classes.

#![forbid(unsafe_code)]
#![no_std]

static ID_START: &[u8] = include_bytes!("start.bin");
static ID_CONTINUE: &[u8] = include_bytes!("continue.bin");

/// ECMA-262 §12.7 `IdentifierStartChar`, also required of an escaped start.
pub fn is_identifier_start(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic() || matches!(c, '$' | '_');
    }
    contains(ID_START, c)
}

/// ECMA-262 §12.7 `IdentifierPartChar`. `ID_Continue` includes both join controls.
pub fn is_identifier_part(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '$' | '_');
    }
    contains(ID_CONTINUE, c)
}

/// ECMA-262 §12.2 `WhiteSpace`, excluding line terminators.
pub const fn is_white_space(c: char) -> bool {
    matches!(c, '\t' | '\u{b}' | '\u{c}' | '\u{feff}')
        || matches!(
            c,
            ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
}

/// ECMA-262 §12.3 `LineTerminator`. A CR-LF pair forms one line break.
pub const fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn contains(ranges: &[u8], c: char) -> bool {
    // Sorted, alternating inclusive starts and exclusive ends.
    let (boundaries, _) = ranges.as_chunks::<4>();
    let count = boundaries.partition_point(|&bytes| u32::from_le_bytes(bytes) <= u32::from(c));
    !count.is_multiple_of(2)
}
