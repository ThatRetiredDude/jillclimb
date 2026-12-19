//@ check-pass
use jillclimb_iterator_state::{Advanced, Cursor, Yielded};
pub fn map(cursor: Cursor) -> Yielded {
    Yielded::Map(cursor.iterator, Advanced::FIRST)
}
