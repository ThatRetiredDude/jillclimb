//@ check-fail
//@ diagnostic-span: 30..40
use willclimb_real::Truncate;
pub fn lane(x: f64) -> i32 { i32::trunc(x) }
//~^ ERROR E0308
