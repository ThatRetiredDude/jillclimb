//@ check-fail
//@ diagnostic-span: 5..37
use jillclimb_iterator_state::{Cursor, Position, Start};
pub fn position(cursor: Cursor) -> Position {
    Position::Yielded(Start::FlatMap(cursor.iterator))
    //~^ ERROR E0308
}
