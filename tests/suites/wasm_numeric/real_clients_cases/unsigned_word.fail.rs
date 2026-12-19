//@ check-fail
//@ diagnostic-span: 45..73
use willclimb_real::{ExactInteger, Float};
pub fn convert(x: i32) -> u64 {
    Float::Double.convert(ExactInteger::U32(i64::from(x).cast_unsigned()))
    //~^ ERROR E0308
}
