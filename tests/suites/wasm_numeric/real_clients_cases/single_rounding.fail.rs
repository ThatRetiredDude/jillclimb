//@ check-fail
//@ diagnostic-span: 69..82
use willclimb_real::{ExactInteger, Float};
pub fn convert(x: u64) -> u64 { Float::Single.convert(ExactInteger::U64(x as f64)) }
//~^ ERROR E0308
