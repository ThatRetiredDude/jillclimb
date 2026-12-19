//@ check-fail
//@ diagnostic-span: 5..56
use jillclimb_number_parse::StringNumber;
pub fn consume(mut token: StringNumber, unit: u16) -> f64 {
    let value = token.finish(); token.push(unit); value
    //~^ ERROR E0382
}
