//! Immutable single-unit strings for ECMAScript string exotic properties.
//! Reading an index must produce a canonical string without mutating the heap.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_value::StringId;

/// Heap slots occupy the interval below this value.
pub const BASE: u32 = 0xfffe_0000;

// An immutable view for every possible UTF-16 code unit, including lone
// surrogates. Construction is evaluated at compile time.
static UNITS: [u16; 65_536] = {
    let mut units = [0u16; 65_536];
    let mut rest: &mut [u16] = &mut units;
    let mut next = 0u16;
    while let Some((value, tail)) = rest.split_first_mut() {
        *value = next;
        next = next.saturating_add(1);
        rest = tail;
    }
    units
};

pub fn id(unit: u16) -> StringId {
    StringId::new(BASE | u32::from(unit))
}

pub fn get(id: StringId) -> Option<&'static [u16]> {
    let index = id.index().checked_sub(BASE)?;
    Some(core::slice::from_ref(
        UNITS.get(usize::try_from(index).ok()?)?,
    ))
}
