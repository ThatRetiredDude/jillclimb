//@ check-pass
use jillclimb_regexp_replace::MatchCursor;
pub fn edit(cursor: &mut MatchCursor, other: MatchCursor) {
    cursor.first = other.first;
}
