//@ check-fail
//@ diagnostic-span: 5..21
use jillclimb_regexp_stack::Match;
pub fn probe(found: Match<'_>) -> Option<core::ops::Range<usize>> {
    found.capture(1)
    //~^ ERROR E0308
}
