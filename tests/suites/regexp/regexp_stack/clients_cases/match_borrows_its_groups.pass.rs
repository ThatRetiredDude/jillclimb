//@ check-pass
use jillclimb_regexp_stack::Match;
pub fn probe(found: Match<'_>) { let _ = found.capture(1); }
