//@ check-fail
//@ diagnostic-span: 21..41
use jillclimb_temporal::FractionDigits;
pub fn parse(n: f64) -> Option<FractionDigits> {
    FractionDigits::from_number(n as u8)
    //~^ ERROR E0308
}
