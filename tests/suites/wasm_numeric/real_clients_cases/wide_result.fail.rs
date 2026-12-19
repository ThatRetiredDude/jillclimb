//@ check-fail
//@ diagnostic-span: 38..48
use willclimb_real::Truncate;
pub fn wide(x: f64) -> Option<u64> { u32::trunc(x).ok() }
//~^ ERROR E0308
