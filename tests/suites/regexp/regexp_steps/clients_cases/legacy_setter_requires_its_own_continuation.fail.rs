//@ check-fail
//@ diagnostic-span: 15..81
use jillclimb_regexp_legacy as legacy;
pub fn retain(state: jillclimb_regexp_steps::Resume) -> legacy::Resume { state }
//~^ ERROR E0308
