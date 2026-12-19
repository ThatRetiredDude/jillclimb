//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb_regexp_replace::MatchCursor;
pub fn edit(cursor: &mut MatchCursor, other: MatchCursor) {
    let _ = cursor.update;
    //~^ ERROR E0609
}
