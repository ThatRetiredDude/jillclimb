//@ check-fail
//@ diagnostic-span: 28..50
use jillclimb_number_parse::{LiteralRadix, Radix, literal};
pub fn read() {
    let _ = literal(b"11", Radix::new(3).unwrap(), || Ok::<_, ()>(()));
    //~^ ERROR E0308
}
