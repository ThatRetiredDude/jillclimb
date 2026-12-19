//! ECMAScript strings contain arbitrary UTF-16 code units, including lone surrogates.

#![no_std]

use core::fmt::{self, Write};
use core::slice;
use core::str::Chars;

/// The lexer needs scalar text and stable byte offsets. For guest source
/// containing lone surrogates, reserve 2048 supplementary private-use
/// scalars. Like surrogates, none can form an identifier or delimiter.
/// Encode a genuine scalar in that range as its two surrogate code units.
/// Only raw source uses this mapping. Unicode escapes retain their value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SourceEncoding {
    #[default]
    Utf8,
    Surrogates,
}

impl SourceEncoding {
    pub fn marker(unit: u16) -> Option<char> {
        match unit {
            0xd800..=0xdfff => char::from_u32(0xf_0000 | u32::from(unit & 0x7ff)),
            _ => None,
        }
    }

    pub fn point(self, scalar: char) -> CodePoint {
        let value = u32::from(scalar);
        match (self, value) {
            (Self::Surrogates, 0xf_0000..=0xf_07ff) => {
                let [low, high, _, _] = value.to_le_bytes();
                CodePoint(Repr::Surrogate(0xd800 | u16::from_le_bytes([low, high])))
            }
            _ => scalar.into(),
        }
    }

    pub const fn text(self, spelling: &str) -> SourceText<'_> {
        SourceText {
            spelling,
            encoding: self,
        }
    }
}

/// A lexer's byte view together with the interpretation of its raw scalars.
#[derive(Clone, Copy)]
pub struct SourceText<'a> {
    pub spelling: &'a str,
    pub encoding: SourceEncoding,
}

impl<'a> SourceText<'a> {
    pub fn units(self) -> SourceUnits<'a> {
        SourceUnits {
            chars: self.spelling.chars(),
            encoding: self.encoding,
            pending: None,
        }
    }
}

impl<'a, T: AsRef<str> + ?Sized> From<&'a T> for SourceText<'a> {
    fn from(text: &'a T) -> Self {
        SourceEncoding::Utf8.text(text.as_ref())
    }
}

#[derive(Clone)]
pub struct SourceUnits<'a> {
    chars: Chars<'a>,
    encoding: SourceEncoding,
    pending: Option<u16>,
}

impl Iterator for SourceUnits<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(low) = self.pending.take() {
            return Some(low);
        }
        let scalar = self.chars.next()?;
        let (first, trailing) = self.encoding.point(scalar).units();
        self.pending = trailing;
        Some(first)
    }
}

/// Append complete code points to a write-only cursor.
#[expect(clippy::mut_mut, reason = "advance the caller's borrowed tail")]
pub struct PointWriter<'w, 'a>(&'w mut &'a mut [u16]);

impl<'w, 'a> PointWriter<'w, 'a> {
    #[expect(clippy::mut_mut, reason = "advance the caller's borrowed tail")]
    pub const fn new(tail: &'w mut &'a mut [u16]) -> Self {
        Self(tail)
    }

    /// Write a run in bounded disjoint groups without exposing the tail.
    /// Until the groups commit, the outer cursor has consumed nothing.
    pub const fn groups<const N: usize>(&mut self) -> PointGroups<'_, 'a, N> {
        PointGroups {
            writer: PointWriter::new(self.0),
            ends: [(0, 0); N],
            len: 0,
        }
    }

    pub fn append(&mut self, point: CodePoint) -> Option<WrittenPoint<'a>> {
        let mut units = [0; 2];
        let encoded = point.encode(&mut units);
        let destination = self.0.split_off_mut(..encoded.len())?;
        destination.copy_from_slice(encoded);
        Some(WrittenPoint(destination))
    }
}

/// A scatter destination. Groups may be filled in any order, but a
/// short or abandoned write cannot advance the output cursor.
pub struct PointGroups<'w, 'a, const N: usize> {
    writer: PointWriter<'w, 'a>,
    ends: [(usize, usize); N],
    len: usize,
}

impl<const N: usize> PointGroups<'_, '_, N> {
    /// Plan only the order. Check physical capacity on each append after
    /// its work debit so short buffers cannot hide an interruption.
    pub fn reserve(&mut self, group: usize, width: usize) -> Option<()> {
        let span = self.ends.get_mut(group)?;
        let end = self.len.checked_add(width)?;
        if span.0 != span.1 {
            return None;
        }
        *span = (self.len, end);
        self.len = end;
        Some(())
    }

    pub fn append(&mut self, group: usize, point: CodePoint) -> Option<()> {
        let (at, limit) = self.ends.get_mut(group)?;
        let mut units = [0; 2];
        let encoded = point.encode(&mut units);
        let end = at.checked_add(encoded.len())?;
        if end > *limit {
            return None;
        }
        self.writer.0.get_mut(*at..end)?.copy_from_slice(encoded);
        *at = end;
        Some(())
    }

    pub fn commit(self) -> Option<()> {
        if self.ends.iter().any(|&(at, end)| at != end) {
            return None;
        }
        self.writer.0.split_off_mut(..self.len)?;
        Some(())
    }
}

/// Exclusive access to exactly the units already written for one code point.
/// Composition can replace this point without addressing any adjacent units.
pub struct WrittenPoint<'a>(&'a mut [u16]);

impl WrittenPoint<'_> {
    /// A width change cannot overwrite a subsequent point or leave a stray unit.
    pub const fn replace(&mut self, scalar: char) -> Option<()> {
        let mut units = [0; 2];
        let encoded = scalar.encode_utf16(&mut units);
        if self.0.len() != encoded.len() {
            return None;
        }
        self.0.copy_from_slice(encoded);
        Some(())
    }
}

/// A Unicode code point, including surrogate code points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodePoint(Repr);

impl CodePoint {
    /// Accepts values from U+0000 through U+10FFFF.
    pub fn new(value: u32) -> Option<Self> {
        if let Some(scalar) = char::from_u32(value) {
            return Some(Self(Repr::Scalar(scalar)));
        }
        // The only non-scalar values that fit in a single unit are surrogates.
        Some(Self(Repr::Surrogate(u16::try_from(value).ok()?)))
    }

    /// Decodes at a code unit index. Starting on a trailing surrogate returns it alone.
    pub fn at(units: &[u16], index: usize) -> Option<Self> {
        let suffix = units.get(index..)?;
        let point = char::decode_utf16(suffix.iter().copied()).next()?;
        Some(match point {
            Ok(scalar) => scalar.into(),
            Err(unpaired) => unpaired.into(),
        })
    }

    /// Decodes the last point in the prefix ending at the exclusive code unit index.
    pub fn before(units: &[u16], end: usize) -> Option<Self> {
        let prefix = units.get(..end)?;
        let width = if matches!(prefix, [.., 0xd800..=0xdbff, 0xdc00..=0xdfff]) {
            2
        } else {
            1
        };
        Self::at(prefix, end.checked_sub(width)?)
    }

    /// Returns the occupied part of a buffer sized for any one code point.
    pub const fn encode(self, buffer: &mut [u16; 2]) -> &[u16] {
        match self.0 {
            Repr::Scalar(scalar) => scalar.encode_utf16(buffer),
            Repr::Surrogate(unit) => {
                let [first, _] = buffer;
                *first = unit;
                slice::from_ref(first)
            }
        }
    }

    /// Decoding a point always yields a first unit. Only astral scalars
    /// yield a trailing unit.
    pub fn units(self) -> (u16, Option<u16>) {
        let mut buffer = [0; 2];
        let pair = self.encode(&mut buffer).len() == buffer.len();
        let [first, second] = buffer;
        (first, pair.then_some(second))
    }

    pub fn value(self) -> u32 {
        match self.0 {
            Repr::Scalar(scalar) => u32::from(scalar),
            Repr::Surrogate(unit) => u32::from(unit),
        }
    }

    pub const fn width(self) -> usize {
        match self.0 {
            Repr::Scalar(scalar) => scalar.len_utf16(),
            Repr::Surrogate(_) => 1,
        }
    }

    /// Returns `None` for a surrogate code point.
    pub const fn scalar(self) -> Option<char> {
        match self.0 {
            Repr::Scalar(scalar) => Some(scalar),
            Repr::Surrogate(_) => None,
        }
    }
}

impl From<char> for CodePoint {
    fn from(scalar: char) -> Self {
        Self(Repr::Scalar(scalar))
    }
}

impl From<core::char::DecodeUtf16Error> for CodePoint {
    fn from(unpaired: core::char::DecodeUtf16Error) -> Self {
        Self(Repr::Surrogate(unpaired.unpaired_surrogate()))
    }
}

/// A borrowed sequence of code units, including unpaired surrogates.
/// Every traversal decodes the same immutable bytes.
#[derive(Clone, Copy)]
pub struct EncodedUnits<'a>(&'a [[u8; 2]]);

impl<'a> EncodedUnits<'a> {
    pub fn from_le_bytes(bytes: &'a [u8]) -> Option<Self> {
        let (pairs, rest) = bytes.as_chunks::<2>();
        rest.is_empty().then_some(Self(pairs))
    }

    pub fn units(self) -> impl ExactSizeIterator<Item = u16> + DoubleEndedIterator + Clone + 'a {
        self.0.iter().copied().map(u16::from_le_bytes)
    }
}

/// ASCII hexadecimal digits in ECMAScript strings.
#[derive(Clone, Copy)]
pub enum Hex {
    Upper,
    Lower,
}

impl Hex {
    /// Accept either case. Check the complete code unit before narrowing.
    pub fn parse_byte(high: u16, low: u16) -> Option<u8> {
        let digit = |unit| char::from_u32(u32::from(unit))?.to_digit(16);
        u8::try_from((digit(high)? << 4) | digit(low)?).ok()
    }

    pub fn byte(self, byte: u8) -> [u16; 2] {
        let digit = |nibble: u8| {
            let base = match self {
                _ if nibble < 10 => b'0',
                Self::Upper => b'A' - 10,
                Self::Lower => b'a' - 10,
            };
            // Both nibbles are four bits wide, so saturation is impossible.
            u16::from(base.saturating_add(nibble))
        };
        [digit(byte >> 4), digit(byte & 15)]
    }

    pub fn unit(self, unit: u16) -> [u16; 4] {
        let [low, high] = unit.to_le_bytes();
        let [a, b] = self.byte(high);
        let [c, d] = self.byte(low);
        [a, b, c, d]
    }
}

/// Write well-formed text to fixed scratch space. An individual `write_str`
/// succeeds in full or leaves the cursor and buffer unchanged. Callers must
/// meter unbounded input and publish formatted output only after success.
pub struct Writer<'a>(slice::IterMut<'a, u16>);

impl<'a> Writer<'a> {
    pub fn new(output: &'a mut [u16]) -> Self {
        Self(output.iter_mut())
    }

    pub fn remaining(&self) -> usize {
        self.0.len()
    }
}

impl Write for Writer<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // UTF-16 never takes more units than UTF-8 bytes. When the byte
        // length does not prove capacity, check just one unit past the end.
        if text.len() > self.remaining() && text.encode_utf16().nth(self.remaining()).is_some() {
            return Err(fmt::Error);
        }
        for unit in text.encode_utf16() {
            *self.0.next().ok_or(fmt::Error)? = unit;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Repr {
    Scalar(char),
    Surrogate(u16),
}
