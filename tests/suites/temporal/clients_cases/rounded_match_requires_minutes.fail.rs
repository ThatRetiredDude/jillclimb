//@ check-fail
//@ diagnostic-span: 53..81
use jillclimb_temporal::{OffsetMatch, UtcOffset};
pub fn expected(offset: UtcOffset) -> OffsetMatch { OffsetMatch::Minutes(offset) }
//~^ ERROR E0308
