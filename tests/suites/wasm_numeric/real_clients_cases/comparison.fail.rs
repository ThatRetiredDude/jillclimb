//@ check-fail
//@ diagnostic-span: 59..84
use willclimb_real::Comparison;
pub fn compare(x: i32, y: i32) -> bool { Comparison::test(willclimb_opcode::I32_ADD, x, y) }
//~^ ERROR E0308
