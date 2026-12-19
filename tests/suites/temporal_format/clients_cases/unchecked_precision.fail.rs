//@ check-fail
//@ diagnostic-span: 53..55
use jillclimb_temporal::FractionDigits;
use jillclimb_temporal_format::Precision;
pub fn precision() -> Precision { Precision::Digits(10) }
//~^ ERROR E0308
