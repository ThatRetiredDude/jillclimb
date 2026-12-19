//@ check-fail
//@ diagnostic-span: 15..69
use jillclimb_regexp_steps as steps;
pub fn retain(state: steps::Resume) -> steps::NumberResume { state }
//~^ ERROR E0308
