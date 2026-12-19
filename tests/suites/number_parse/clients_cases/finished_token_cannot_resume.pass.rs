//@ check-pass
use jillclimb_number_parse::StringNumber;
pub fn consume(mut token: StringNumber, unit: u16) -> f64 {
    token.push(unit); token.finish()
}
