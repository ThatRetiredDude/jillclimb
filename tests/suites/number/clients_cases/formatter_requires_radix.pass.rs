//@ check-pass
use jillclimb_number::{Radix, radix};
pub fn format() { let _ = radix(0.0, Radix::DECIMAL, &mut []); }
