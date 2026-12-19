//@ check-fail
//@ diagnostic-span: 60..101
use jillclimb_property::Change; pub fn empty() -> Change { Change::Accessor { get: None, set: None } }
//~^ ERROR E0599
