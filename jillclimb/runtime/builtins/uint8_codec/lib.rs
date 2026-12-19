//! The byte and UTF-16 transformations for ECMA-262 `Uint8Array` codecs.
#![no_std]

use core::ops::Range;

use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_utf16::Hex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decode {
    Hex,
    Base64(Alphabet, LastChunk),
}

impl Decode {
    /// Determine the prefix to write, including when the following chunk
    /// causes a `SyntaxError`. Lookahead can extend past the reported prefix.
    pub fn measure<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &'a [u16],
        maximum: usize,
    ) -> Result<Decoded<'a>, Fault<H::Error>>
    where
        H: Host,
    {
        let prefix = self.run(host, budget, input, maximum, None)?;
        Ok(Decoded {
            source: input.get(..prefix.read).ok_or(Fault::InvalidState)?,
            codec: self,
            written: prefix.written,
            invalid: prefix.invalid,
        })
    }

    /// Decode the complete input into unpublished storage. Discard that
    /// storage on failure, including malformed input or an inexact size.
    pub fn decode_exact<H>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &[u16],
        out: &mut [u8],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let decoded = self.run(host, budget, input, usize::MAX, Some(out))?;
        if decoded.invalid || decoded.written != out.len() || decoded.read != input.len() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &[u16],
        maximum: usize,
        mut output: Option<&mut [u8]>,
    ) -> Result<Prefix, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let mut result = Prefix {
            read: 0,
            written: 0,
            invalid: false,
        };
        // FromHex rejects odd length even with a zero-length destination.
        if self == Self::Hex && !input.len().is_multiple_of(2) {
            result.invalid = true;
            return Ok(result);
        }
        let mut rest = input;
        while !rest.is_empty() && result.written < maximum {
            let left = maximum
                .checked_sub(result.written)
                .ok_or(Fault::InvalidState)?;
            let chunk = match self {
                Self::Hex => {
                    budget.charge(host, Resource::Fuel, 2)?;
                    let [high, low, tail @ ..] = rest else {
                        return Err(Fault::InvalidState);
                    };
                    rest = tail;
                    if let Some(value) = Hex::parse_byte(*high, *low) {
                        Chunk::One([value])
                    } else {
                        Chunk::Invalid
                    }
                }
                Self::Base64(alphabet, last) => {
                    alphabet.chunk(host, budget, &mut rest, last, left)?
                }
            };
            let bytes: &[u8] = match &chunk {
                Chunk::One(bytes) => bytes,
                Chunk::Two(bytes) => bytes,
                Chunk::Three(bytes) => bytes,
                Chunk::End => {
                    result.read = input.len();
                    break;
                }
                Chunk::Partial => break,
                Chunk::Invalid => {
                    result.invalid = true;
                    break;
                }
            };
            let end = result
                .written
                .checked_add(bytes.len())
                .ok_or(Fault::Overflow)?;
            if end > maximum {
                return Err(Fault::InvalidState);
            }
            if let Some(out) = &mut output {
                out.get_mut(result.written..end)
                    .ok_or(Fault::Capacity)?
                    .copy_from_slice(bytes);
            }
            result.read = input
                .len()
                .checked_sub(rest.len())
                .ok_or(Fault::InvalidState)?;
            result.written = end;
        }
        Ok(result)
    }
}

/// A prefix of the original immutable string. A malformed suffix is excluded.
#[derive(Debug)]
pub struct Decoded<'a> {
    source: &'a [u16],
    codec: Decode,
    written: usize,
    invalid: bool,
}

impl Decoded<'_> {
    pub const fn read(&self) -> usize {
        self.source.len()
    }

    pub const fn written(&self) -> usize {
        self.written
    }

    pub const fn invalid(&self) -> bool {
        self.invalid
    }

    /// Decode into unpublished, exactly sized byte storage. The caller must
    /// discard that storage if a terminal fault interrupts the second pass.
    pub fn write<H>(
        self,
        host: &H,
        budget: &mut Budget,
        out: &mut [u8],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        if out.len() != self.written {
            return Err(Fault::Capacity);
        }
        self.codec.decode_exact(host, budget, self.source, out)
    }
}

struct Prefix {
    read: usize,
    written: usize,
    invalid: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Alphabet {
    Standard,
    Url,
}

impl Alphabet {
    fn chunk<H>(
        self,
        host: &H,
        budget: &mut Budget,
        rest: &mut &[u16],
        last: LastChunk,
        left: usize,
    ) -> Result<Chunk, Fault<H::Error>>
    where
        H: Host,
    {
        let mut digits = [0; 4];
        let mut size = 4;
        for (i, digit) in digits.iter_mut().enumerate() {
            let Some(unit) = next(host, budget, rest)? else {
                if i == 0 {
                    return Ok(Chunk::End);
                }
                if last == LastChunk::StopBeforePartial {
                    return Ok(Chunk::Partial);
                }
                if last == LastChunk::Strict || i == 1 {
                    return Ok(Chunk::Invalid);
                }
                size = i;
                break;
            };
            if unit == u16::from(b'=') {
                if i < 2 {
                    return Ok(Chunk::Invalid);
                }
                if i == 2 {
                    match next(host, budget, rest)? {
                        Some(0x3d) => {}
                        None if last == LastChunk::StopBeforePartial => return Ok(Chunk::Partial),
                        _ => return Ok(Chunk::Invalid),
                    }
                }
                if next(host, budget, rest)?.is_some() {
                    return Ok(Chunk::Invalid);
                }
                size = i;
                break;
            }
            let Some(value) = self.digit(unit) else {
                return Ok(Chunk::Invalid);
            };
            // Even when the next digit won't fit, it must be in the alphabet.
            if matches!((left, i), (1, 2) | (2, 3)) {
                return Ok(Chunk::Partial);
            }
            *digit = value;
        }
        let [a, b, c, d] = digits;
        let first = (a << 2) | (b >> 4);
        let second = (b << 4) | (c >> 2);
        let third = (c << 6) | d;
        Ok(match size {
            2 if last != LastChunk::Strict || second == 0 => Chunk::One([first]),
            3 if last != LastChunk::Strict || third == 0 => Chunk::Two([first, second]),
            4 => Chunk::Three([first, second, third]),
            _ => Chunk::Invalid,
        })
    }

    fn digit(self, unit: u16) -> Option<u8> {
        let byte = u8::try_from(unit).ok()?;
        match byte {
            b'A'..=b'Z' => byte.checked_sub(b'A'),
            b'a'..=b'z' => byte.checked_sub(b'a')?.checked_add(26),
            b'0'..=b'9' => byte.checked_sub(b'0')?.checked_add(52),
            b'+' if self == Self::Standard => Some(62),
            b'/' if self == Self::Standard => Some(63),
            b'-' if self == Self::Url => Some(62),
            b'_' if self == Self::Url => Some(63),
            _ => None,
        }
    }

    const fn table(self) -> &'static [u8; 64] {
        match self {
            Self::Standard => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
            Self::Url => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}

enum Chunk {
    One([u8; 1]),
    Two([u8; 2]),
    Three([u8; 3]),
    End,
    Partial,
    Invalid,
}

#[derive(Clone, Copy, Debug)]
pub enum Encode {
    Hex,
    Base64 {
        alphabet: Alphabet,
        omit_padding: bool,
    },
}

impl Encode {
    pub fn size(self, bytes: usize) -> Option<usize> {
        match self {
            Self::Hex => bytes.checked_mul(2),
            Self::Base64 { omit_padding, .. } => {
                let tail = match bytes.checked_rem(3)? {
                    0 => 0,
                    1 if omit_padding => 2,
                    2 if omit_padding => 3,
                    _ => 4,
                };
                bytes.checked_div(3)?.checked_mul(4)?.checked_add(tail)
            }
        }
    }

    /// Encode into a private UTF-16 slice before publishing the string.
    pub fn write<H>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &[u8],
        output: &mut [u16],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.write_range(host, budget, 0..input.len(), output, |index| {
            input.get(index).copied().ok_or(Fault::Capacity)
        })
    }

    /// Read bytes in increasing order. A shared source stays live without
    /// requiring a byte slice or an intermediate copy of the whole input.
    pub fn write_range<H>(
        self,
        host: &H,
        budget: &mut Budget,
        mut input: Range<usize>,
        output: &mut [u16],
        mut read: impl FnMut(usize) -> Result<u8, Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        if input.start > input.end
            || output.len() != self.size(input.len()).ok_or(Fault::Overflow)?
        {
            return Err(Fault::Capacity);
        }
        match self {
            Self::Hex => {
                for (index, pair) in input.zip(output.as_chunks_mut::<2>().0) {
                    budget.charge(host, Resource::Fuel, 1)?;
                    *pair = Hex::Lower.byte(read(index)?);
                }
            }
            Self::Base64 { alphabet, .. } => {
                for chunk in output.chunks_mut(4) {
                    let length = input.len().min(3);
                    budget.charge(host, Resource::Fuel, length)?;
                    let mut bytes = [0; 3];
                    for (byte, index) in bytes.iter_mut().zip(&mut input) {
                        *byte = read(index)?;
                    }
                    let [a, b, c] = bytes;
                    let digits = [
                        a >> 2,
                        ((a & 3) << 4) | (b >> 4),
                        ((b & 15) << 2) | (c >> 6),
                        c & 63,
                    ];
                    for (i, (unit, digit)) in chunk.iter_mut().zip(digits).enumerate() {
                        *unit = if i > length {
                            u16::from(b'=')
                        } else {
                            code(alphabet.table(), digit)?
                        };
                    }
                }
            }
        }
        Ok(())
    }
}

fn code<E>(table: &[u8], digit: u8) -> Result<u16, Fault<E>> {
    Ok(u16::from(
        *table.get(usize::from(digit)).ok_or(Fault::InvalidState)?,
    ))
}

fn next<H>(host: &H, budget: &mut Budget, rest: &mut &[u16]) -> Result<Option<u16>, Fault<H::Error>>
where
    H: Host,
{
    while let Some((&unit, tail)) = rest.split_first() {
        budget.charge(host, Resource::Fuel, 1)?;
        *rest = tail;
        // ASCII whitespace excludes U+000B VERTICAL TAB.
        if !matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
            return Ok(Some(unit));
        }
    }
    Ok(None)
}
