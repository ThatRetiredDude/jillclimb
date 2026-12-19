//@ check-fail
//@ diagnostic-span: 75..95
use willclimb_real::Comparison;
pub fn compare(x: i32, y: i32) -> bool { Comparison::test(Comparison::Lt, x, y.cast_unsigned()) }
//~^ ERROR E0308
