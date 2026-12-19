//@ check-fail
//@ diagnostic-span: 53..61
use jillclimb_temporal_parse::Parsed;
use jillclimb_civil_time::Time;
pub fn set(record: &mut Parsed<'_>) { record.time = Some(-1); }
//~^ ERROR E0308
