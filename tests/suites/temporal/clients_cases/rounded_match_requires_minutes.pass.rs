//@ check-pass
use jillclimb_temporal::{OffsetMatch, UtcOffset};
pub fn expected(offset: UtcOffset) -> OffsetMatch { OffsetMatch::Exact(offset) }
