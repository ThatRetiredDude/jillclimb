//! ECMA-262 lexical character classes over Unicode scalar values.
//! An unpaired surrogate belongs to none of these classes.

#![no_std]

use core::num::NonZeroU8;

static ID_START: &[u8] = include_bytes!("start.bin");
static ID_CONTINUE: &[u8] = include_bytes!("continue.bin");

/// A base accepted by Number and `BigInt` text conversions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Radix(NonZeroU8);

impl Radix {
    pub const DECIMAL: Self = Self::literal(LiteralRadix::Decimal);
    pub const HEXADECIMAL: Self = Self::literal(LiteralRadix::Hexadecimal);

    /// Admit the result of guest integer coercion without truncation.
    pub fn new(value: i64) -> Option<Self> {
        let base @ 2..=36 = u8::try_from(value).ok()? else {
            return None;
        };
        Some(Self(NonZeroU8::new(base)?))
    }

    const fn literal(value: LiteralRadix) -> Self {
        Self(NonZeroU8::MIN.saturating_add(value.base().saturating_sub(1)))
    }

    pub const fn base(self) -> u8 {
        self.0.get()
    }

    pub const fn divisor(self) -> NonZeroU8 {
        self.0
    }
}

impl From<LiteralRadix> for Radix {
    fn from(value: LiteralRadix) -> Self {
        Self::literal(value)
    }
}

/// Integer bases shared by numeric literals, `StringToNumber` and `StringToBigInt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralRadix {
    Binary,
    Octal,
    Decimal,
    Hexadecimal,
}

impl LiteralRadix {
    /// Recognize the letter immediately following an unsigned leading zero.
    pub const fn prefix(letter: char) -> Option<Self> {
        match letter {
            'b' | 'B' => Some(Self::Binary),
            'o' | 'O' => Some(Self::Octal),
            'x' | 'X' => Some(Self::Hexadecimal),
            _ => None,
        }
    }

    pub const fn base(self) -> u8 {
        match self {
            Self::Binary => 2,
            Self::Octal => 8,
            Self::Decimal => 10,
            Self::Hexadecimal => 16,
        }
    }

    pub fn digit(self, c: char) -> Option<u32> {
        let digit = c.to_digit(16)?;
        (digit < u32::from(self.base())).then_some(digit)
    }
}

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
