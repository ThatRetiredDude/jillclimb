//@ check-fail
//@ diagnostic-span: 26..58
use jillclimb_number::Radix;
pub fn base() -> Radix { Radix(core::num::NonZeroU8::MIN) }
//~^ ERROR E0423
