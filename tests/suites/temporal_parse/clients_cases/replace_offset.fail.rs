//@ check-fail
//@ diagnostic-span: 58..65
use jillclimb_temporal_parse::{Offset, Parsed};
use jillclimb_civil_time::{MinuteOffset, OffsetMatch};
pub fn set(record: &mut Parsed<'_>, minutes: i16) -> Option<()> {
    record.offset = Offset::Numeric(OffsetMatch::Minutes(minutes));
    //~^ ERROR E0308
    Some(())
}
