//@ check-fail
//@ diagnostic-span: 35..38
use jillclimb_iterator_state::{Advanced, Cursor, Yielded};
pub fn map(cursor: Cursor) -> Yielded {
    Yielded::Map(cursor.iterator, 0.0)
    //~^ ERROR E0308
}
