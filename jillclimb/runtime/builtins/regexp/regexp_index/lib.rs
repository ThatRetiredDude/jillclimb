//! Dynamic flag checks and `AdvanceStringIndex` for `RegExp` symbol methods.

#![forbid(unsafe_code)]
#![no_std]

use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_utf16::CodePoint;

/// Symbol methods read the observable "flags" property. Its string can
/// contain duplicates, both Unicode flags or arbitrary other characters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Modes {
    pub global: bool,
    /// Either the 'u' or 'v' flag selects code-point iteration.
    pub unicode: bool,
    pub sticky: bool,
}

impl Modes {
    pub fn scan<H>(host: &H, budget: &mut Budget, flags: &[u16]) -> Result<Self, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let mut modes = Self::default();
        for &unit in flags {
            budget.charge(host, Resource::Fuel, 1)?;
            match u8::try_from(unit) {
                Ok(b'g') => modes.global = true,
                Ok(b'u' | b'v') => modes.unicode = true,
                Ok(b'y') => modes.sticky = true,
                _ => {}
            }
        }
        Ok(modes)
    }
}

/// Move past an empty match. At or beyond the end of the input this
/// advances by one, even when the current index is 2^53 - 1.
pub fn advance(input: &[u16], index: usize, full_unicode: bool) -> Option<usize> {
    let width = if full_unicode {
        CodePoint::at(input, index).map_or(1, CodePoint::width)
    } else {
        1
    };
    index.checked_add(width)
}
