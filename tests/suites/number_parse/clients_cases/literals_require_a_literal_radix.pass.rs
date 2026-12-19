//@ check-pass
use jillclimb_number_parse::{LiteralRadix, Radix, literal};
pub fn read() {
    let _ = literal(b"11", LiteralRadix::Binary, || Ok::<_, ()>(()));
}
