//@ check-fail
//@ diagnostic-span: 48..60
use jillclimb_regexp_stack::Match;
pub fn probe(found: Match<'_>) { let _ = found.descriptor(); }
//~^ ERROR E0599
