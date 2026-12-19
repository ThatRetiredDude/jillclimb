//@ check-pass
use willclimb_real::Truncate;
pub fn lane(x: f64) -> i32 { i32::trunc_sat(x) }
