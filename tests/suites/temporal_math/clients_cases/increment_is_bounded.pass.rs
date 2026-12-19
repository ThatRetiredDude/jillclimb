//@ check-pass
use jillclimb_temporal_math::{Increment, Rounding};
pub fn update(r: &mut Rounding) { r.increment = Increment::ONE; }
