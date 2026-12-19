//@ check-fail
//@ diagnostic-span: 30..44
use willclimb_real::Truncate;
pub fn lane(x: f64) -> i32 { i64::trunc_sat(x) }
//~^ ERROR E0308
