//@ check-fail
//@ diagnostic-span: 60..104
use jillclimb_property::Change; pub fn empty() -> Change { Change::Data { value: None, writable: None } }
//~^ ERROR E0308
