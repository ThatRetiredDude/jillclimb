//@ check-fail
//@ diagnostic-span: 15..64
use jillclimb_regexp_get as get;
pub fn retain(state: get::Resume) -> get::FlagsResume { state }
//~^ ERROR E0308
