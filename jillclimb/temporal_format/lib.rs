//! Deterministic ISO string formatting for Temporal.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// The optional decimal point and digits of a fractional second.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fraction {
    value: u32,
    width: u8,
}

impl Fraction {
    /// Take the first `precision` of nine digits, or trim trailing zeros
    /// when precision is absent. The caller rounds the time before formatting.
    pub fn new(nanos: u32, precision: Option<u8>) -> Option<Self> {
        if nanos >= 1_000_000_000 || precision.is_some_and(|digits| digits > 9) {
            return None;
        }
        let mut value = nanos;
        let mut width = 9_u8;
        while width > 0 {
            let keep = match precision {
                Some(digits) => width == digits,
                None => !value.is_multiple_of(10),
            };
            if keep {
                break;
            }
            value /= 10;
            width = width.checked_sub(1)?;
        }
        Some(Self { value, width })
    }
}

impl fmt::Display for Fraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.width == 0 {
            return Ok(());
        }
        write!(
            f,
            ".{:0width$}",
            self.value,
            width = usize::from(self.width)
        )
    }
}
