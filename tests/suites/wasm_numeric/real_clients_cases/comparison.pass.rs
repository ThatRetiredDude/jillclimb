//@ check-pass
use willclimb_real::Comparison;
pub fn compare(x: i32, y: i32) -> bool { Comparison::test(Comparison::Lt, x, y) }
