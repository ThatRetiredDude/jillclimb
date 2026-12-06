//! UTF-16 output for `RegExp.escape` and the `RegExp.prototype.source` getter.
//! Each iterator step has bounded work and produces at most six code units.
#![no_std]
#![forbid(unsafe_code)]

use core::iter;

use character::{is_line_terminator, is_white_space};

const BACKSLASH: u16 = 0x5c;

enum Piece {
    Unit([u16; 1]),
    Pair([u16; 2]),
    Short([u16; 4]),
    Long([u16; 6]),
}

impl Piece {
    const fn hexadecimal(unit: u16) -> Self {
        let third = hex(unit >> 4);
        let fourth = hex(unit);
        if unit <= 0xff {
            Self::Short([BACKSLASH, 0x78, third, fourth])
        } else {
            Self::Long([
                BACKSLASH,
                0x75,
                hex(unit >> 12),
                hex(unit >> 8),
                third,
                fourth,
            ])
        }
    }

    fn control(letter: u8) -> Self {
        Self::Pair([BACKSLASH, u16::from(letter)])
    }

    fn line_terminator(unit: u16) -> Option<Self> {
        match unit {
            0x0a => Some(Self::control(b'n')),
            0x0d => Some(Self::control(b'r')),
            0x2028 | 0x2029 => Some(Self::hexadecimal(unit)),
            _ => None,
        }
    }
}

impl AsRef<[u16]> for Piece {
    fn as_ref(&self) -> &[u16] {
        match self {
            Self::Unit(units) => units,
            Self::Pair(units) => units,
            Self::Short(units) => units,
            Self::Long(units) => units,
        }
    }
}

/// ECMA-262 `RegExp.escape`, after the caller has required a primitive String.
pub fn escape(input: &[u16]) -> impl Iterator<Item = impl AsRef<[u16]>> + Clone {
    char::decode_utf16(input.iter().copied())
        .enumerate()
        .map(|(index, result)| {
            let scalar = match result {
                Ok(scalar) => scalar,
                Err(error) => return Piece::hexadecimal(error.unpaired_surrogate()),
            };
            let Ok(unit) = u16::try_from(scalar) else {
                let mut pair = [0; 2];
                scalar.encode_utf16(&mut pair);
                return Piece::Pair(pair);
            };
            match scalar {
                '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}'
                | '|' | '/' => Piece::Pair([BACKSLASH, unit]),
                '\t' => Piece::control(b't'),
                '\n' => Piece::control(b'n'),
                '\u{b}' => Piece::control(b'v'),
                '\u{c}' => Piece::control(b'f'),
                '\r' => Piece::control(b'r'),
                _ => {
                    if (index == 0 && scalar.is_ascii_alphanumeric())
                        || (scalar.is_ascii_punctuation() && scalar != '_')
                        || is_white_space(scalar)
                        || is_line_terminator(scalar)
                    {
                        Piece::hexadecimal(unit)
                    } else {
                        Piece::Unit([unit])
                    }
                }
            }
        })
}

/// ECMA-262 `EscapeRegExpPattern` on a successfully parsed pattern.
/// A literal delimiter can appear unescaped inside a class in legacy and u
/// modes. In v mode, class syntax already requires escaping every delimiter.
pub fn source(pattern: &[u16]) -> impl Iterator<Item = impl AsRef<[u16]>> + Clone {
    let mut empty = pattern.is_empty();
    let mut units = pattern.iter().copied();
    let mut in_class = false;
    iter::from_fn(move || {
        if empty {
            empty = false;
            return Some(Piece::Short([0x28, 0x3f, 0x3a, 0x29]));
        }
        let unit = units.next()?;
        match unit {
            BACKSLASH => {
                if let Some(next) = units.next() {
                    // Legacy patterns can identity-escape a literal line
                    // terminator. Reuse that backslash for its control escape.
                    return Some(Piece::line_terminator(next).unwrap_or(Piece::Pair([unit, next])));
                }
            }
            0x2f if !in_class => return Some(Piece::Pair([BACKSLASH, unit])),
            0x5b => in_class = true,
            0x5d => in_class = false,
            _ => {}
        }
        Some(Piece::line_terminator(unit).unwrap_or(Piece::Unit([unit])))
    })
}

const fn hex(unit: u16) -> u16 {
    let digit = unit & 0xf;
    let offset = if digit < 10 { 0x30 } else { 0x57 };
    digit.saturating_add(offset)
}
