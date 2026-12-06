//! URI processing and Annex B escape functions after ECMAScript `ToString`.
#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::{fmt, mem, slice, str};

const RESERVED: &[u8] = b";/?:@&=+$,#";
const PERCENT: u16 = 0x25;
const SMALL_U: u16 = 0x75;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    EncodeUri,
    EncodeUriComponent,
    DecodeUri,
    DecodeUriComponent,
    Escape,
    Unescape,
}

impl Operation {
    pub const fn transform(self, input: &[u16]) -> Transform<'_> {
        Transform {
            operation: self,
            input,
            scratch: [[0; 3]; 4],
        }
    }
}

pub struct Transform<'a> {
    operation: Operation,
    input: &'a [u16],
    // A scalar encodes as at most four percent-escaped UTF-8 bytes.
    scratch: [[u16; 3]; 4],
}

impl<'a> Transform<'a> {
    /// Consumes and produces 1–12 code units per successful step. The caller
    /// must meter work and discard any accumulated output on error. Further
    /// steps after an error or the end of the input return `Ok(None)`.
    pub fn next_chunk(&mut self) -> Result<Option<&[u16]>, Malformed> {
        let input = mem::take(&mut self.input);
        let Some((unit, rest)) = input.split_first() else {
            return Ok(None);
        };
        match self.operation {
            Operation::EncodeUri | Operation::EncodeUriComponent => {
                if let Ok(byte) = u8::try_from(*unit)
                    && (byte.is_ascii_alphanumeric()
                        || b"_-.!~*'()".contains(&byte)
                        || self.operation == Operation::EncodeUri && RESERVED.contains(&byte))
                {
                    self.input = rest;
                    return Ok(Some(slice::from_ref(unit)));
                }
                Ok(Some(self.encode(input)?))
            }
            Operation::DecodeUri | Operation::DecodeUriComponent => {
                if *unit == PERCENT {
                    return Ok(Some(self.decode(input)?));
                }
                self.input = rest;
                Ok(Some(slice::from_ref(unit)))
            }
            Operation::Escape => {
                self.input = rest;
                Ok(Some(self.escape(unit)))
            }
            Operation::Unescape => {
                self.input = rest;
                if *unit == PERCENT
                    && let Some((decoded, tail)) = unescape(rest)
                {
                    self.input = tail;
                    let [[first, ..], ..] = &mut self.scratch;
                    *first = decoded;
                    return Ok(Some(slice::from_ref(first)));
                }
                Ok(Some(slice::from_ref(unit)))
            }
        }
    }

    fn encode(&mut self, input: &'a [u16]) -> Result<&[u16], Malformed> {
        let Some(Ok(scalar)) = char::decode_utf16(input.iter().copied()).next() else {
            return Err(Malformed);
        };
        let mut buffer = [0; 4];
        let utf8 = scalar.encode_utf8(&mut buffer);
        let escapes = self.scratch.get_mut(..utf8.len()).ok_or(Malformed)?;
        for (escape, byte) in escapes.iter_mut().zip(utf8.bytes()) {
            *escape = percent(byte);
        }
        self.input = input.get(scalar.len_utf16()..).ok_or(Malformed)?;
        Ok(escapes.as_flattened())
    }

    fn decode(&mut self, input: &'a [u16]) -> Result<&[u16], Malformed> {
        let mut tail = input;
        let lead = read_byte(&mut tail)?;
        if self.operation == Operation::DecodeUri && RESERVED.contains(&lead) {
            // Preserve the exact spelling, including lowercase hex digits.
            let escape = input.first_chunk::<3>().ok_or(Malformed)?;
            self.input = tail;
            return Ok(escape);
        }
        let width = match lead {
            0x00..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return Err(Malformed),
        };
        let mut bytes = [lead; 4];
        let sequence = bytes.get_mut(..width).ok_or(Malformed)?;
        for byte in sequence.iter_mut().skip(1) {
            *byte = read_byte(&mut tail)?;
        }
        // Reject invalid continuations, overlong forms, surrogates and
        // scalars beyond U+10FFFF. A valid U+FFFD must decode normally.
        let utf8 = str::from_utf8(sequence).map_err(|_| Malformed)?;
        let scalar = utf8.chars().next().ok_or(Malformed)?;
        let [first, ..] = &mut self.scratch;
        self.input = tail;
        Ok(scalar.encode_utf16(first))
    }

    fn escape(&mut self, unit: &'a u16) -> &[u16] {
        let [low, high] = unit.to_le_bytes();
        if high == 0 {
            if low.is_ascii_alphanumeric() || b"_@*+-./".contains(&low) {
                return slice::from_ref(unit);
            }
            let [first, ..] = &mut self.scratch;
            *first = percent(low);
            return first;
        }
        let [pair @ .., _, _] = &mut self.scratch;
        let [_, a, b] = percent(high);
        let [_, c, d] = percent(low);
        *pair = [[PERCENT, SMALL_U, a], [b, c, d]];
        pair.as_flattened()
    }
}

/// Malformed UTF-16 during encoding or malformed URI escapes during decoding.
/// The global function throws a guest `URIError`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("malformed URI sequence")
    }
}

impl Error for Malformed {}

fn percent(byte: u8) -> [u16; 3] {
    let hex = |nibble: u8| {
        let base = if nibble < 10 { b'0' } else { b'A' - 10 };
        // The nibble is four bits wide, so saturation is impossible.
        u16::from(base.saturating_add(nibble))
    };
    [PERCENT, hex(byte >> 4), hex(byte & 15)]
}

fn read_byte(input: &mut &[u16]) -> Result<u8, Malformed> {
    let [PERCENT, high, low, tail @ ..] = *input else {
        return Err(Malformed);
    };
    let byte = hex_byte(*high, *low).ok_or(Malformed)?;
    *input = tail;
    Ok(byte)
}

fn unescape(input: &[u16]) -> Option<(u16, &[u16])> {
    match input {
        [SMALL_U, a, b, c, d, tail @ ..] => {
            let high = hex_byte(*a, *b)?;
            let low = hex_byte(*c, *d)?;
            Some((u16::from_le_bytes([low, high]), tail))
        }
        [high, low, tail @ ..] => Some((u16::from(hex_byte(*high, *low)?), tail)),
        _ => None,
    }
}

fn hex_byte(high: u16, low: u16) -> Option<u8> {
    let digit = |unit| char::from_u32(u32::from(unit))?.to_digit(16);
    u8::try_from((digit(high)? << 4) | digit(low)?).ok()
}
