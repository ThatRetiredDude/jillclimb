//@ check-pass
use jillclimb_temporal::{Offset, UtcOffset};
pub fn explicit(ns: i64) -> Option<Offset> {
    Some(Offset::Use(UtcOffset::from_nanoseconds(ns)?))
}
