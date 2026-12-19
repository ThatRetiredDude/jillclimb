//@ check-fail
//@ diagnostic-span: 38..43
use jillclimb_number::{Radix, radix};
pub fn format() { let _ = radix(0.0, 1_u8, &mut []); }
//~^ ERROR E0308
