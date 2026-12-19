//@ check-pass
use willclimb_real::Truncate;
pub fn wide(x: f64) -> Option<u64> { u64::trunc(x).ok() }
