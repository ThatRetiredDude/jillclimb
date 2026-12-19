//@ check-fail
//@ diagnostic-span: 22..24
use jillclimb_temporal::{Offset, UtcOffset};
pub fn explicit(ns: i64) -> Option<Offset> {
    Some(Offset::Use(ns))
    //~^ ERROR E0308
}
