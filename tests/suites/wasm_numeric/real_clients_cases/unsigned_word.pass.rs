//@ check-pass
use willclimb_real::{ExactInteger, Float};
pub fn convert(x: i32) -> u64 {
    Float::Double.convert(ExactInteger::U32(x.cast_unsigned()))
}
