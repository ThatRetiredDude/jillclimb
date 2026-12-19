//@ check-pass
use willclimb_real::{ExactInteger, Float};
pub fn convert(x: u64) -> u64 { Float::Single.convert(ExactInteger::U64(x)) }
