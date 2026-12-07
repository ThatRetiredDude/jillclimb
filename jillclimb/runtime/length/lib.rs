//! ECMAScript lengths and indices after observable argument coercions.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use jillclimb_binary::{from_int64, to_integer_saturating, to_uint32};

/// An array-like length, always representable exactly as a Number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Length(usize);

impl Length {
    pub const MAX: Self = Self(9_007_199_254_740_991);

    pub const fn new(length: usize) -> Option<Self> {
        if length <= Self::MAX.0 {
            Some(Self(length))
        } else {
            None
        }
    }

    /// Numeric part of `ToLength`. Only negative integers fail the conversion
    /// to usize on the interpreter's 64-bit targets.
    pub fn from_number(value: f64) -> Self {
        let length = usize::try_from(to_integer_saturating(value)).unwrap_or(0);
        Self(length.min(Self::MAX.0))
    }

    /// Numeric part of `ToIndex`. An out-of-range integer requires a `RangeError`.
    pub fn from_index(value: f64) -> Option<Self> {
        Self::new(usize::try_from(to_integer_saturating(value)).ok()?)
    }

    /// Decode a saved length or offset. Only the exact Number emitted by
    /// `number` is valid, including positive zero for an empty length.
    pub fn from_exact(value: f64) -> Option<Self> {
        let length = Self::from_number(value);
        (length.number().to_bits() == value.to_bits()).then_some(length)
    }

    pub const fn get(self) -> usize {
        self.0
    }

    pub fn number(self) -> f64 {
        // Both types are 64 bits and the sign bit of a length is always clear.
        from_int64(i64::from_ne_bytes(self.0.to_ne_bytes()))
    }

    /// An element position for `at` and `with`. Supply the result of
    /// `ToIntegerOrInfinity` saturated to i64, including for infinite inputs.
    pub fn relative_index(self, index: i64) -> Option<usize> {
        let index = absolute_index(index, self.0)?;
        (index < self.0).then_some(index)
    }

    /// `ToClampedIndex` on a saturated integer, allowing the end position.
    pub fn clamped_index(self, index: i64) -> usize {
        clamped_index(index, self.0)
    }

    /// Starting element for `lastIndexOf`. Negative indices preceding the
    /// first element and empty receivers yield no elements.
    pub fn last_index(self, index: i64) -> Option<usize> {
        Some(absolute_index(index, self.0)?.min(self.0.checked_sub(1)?))
    }
}

/// `ToAbsoluteIndex` after integer saturation. Positions before the start
/// yield `None`. The caller decides how to handle positions at or past the end.
pub fn absolute_index(index: i64, length: usize) -> Option<usize> {
    let magnitude = usize::try_from(index.unsigned_abs()).ok()?;
    if index < 0 {
        length.checked_sub(magnitude)
    } else {
        Some(magnitude)
    }
}

/// `ToClampedIndex` for both array-like lengths and UTF-16 slice lengths.
pub fn clamped_index(index: i64, length: usize) -> usize {
    absolute_index(index, length).unwrap_or(0).min(length)
}

/// An Array length must equal its unsigned 32-bit conversion under
/// `SameValueZero`. For `ArraySetLength` the caller must account for both
/// observable conversions of a non-Number value.
pub fn array_length(value: f64) -> Option<u32> {
    let length = to_uint32(value);
    (value.partial_cmp(&f64::from(length)) == Some(Ordering::Equal)).then_some(length)
}
