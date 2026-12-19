//@ check-fail
//@ diagnostic-span: 49..50
use jillclimb_temporal_math::{Increment, Rounding};
pub fn update(r: &mut Rounding) { r.increment = 0; }
//~^ ERROR E0308
