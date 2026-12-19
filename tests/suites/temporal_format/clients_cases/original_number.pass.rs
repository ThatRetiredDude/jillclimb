//@ check-pass
use jillclimb_temporal::FractionDigits;
pub fn parse(n: f64) -> Option<FractionDigits> {
    FractionDigits::from_number(n)
}
