//@ check-pass
use jillclimb_temporal::FractionDigits;
use jillclimb_temporal_format::Precision;
pub fn precision() -> Precision { Precision::Digits(FractionDigits::NANOSECOND) }
