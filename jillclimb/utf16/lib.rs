//! ECMAScript strings contain arbitrary UTF-16 code units, including lone surrogates.

#![forbid(unsafe_code)]
#![no_std]

use core::slice;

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
        Some(Self(match point {
            Ok(scalar) => Repr::Scalar(scalar),
            Err(unpaired) => Repr::Surrogate(unpaired.unpaired_surrogate()),
        }))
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Repr {
    Scalar(char),
    Surrogate(u16),
}
