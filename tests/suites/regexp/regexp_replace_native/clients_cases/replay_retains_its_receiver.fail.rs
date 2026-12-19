//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_regexp_replace::MatchCursor;
pub fn edit(cursor: &mut MatchCursor, other: MatchCursor) {
    let _ = &mut cursor.matcher;
    //~^ ERROR E0616
}
