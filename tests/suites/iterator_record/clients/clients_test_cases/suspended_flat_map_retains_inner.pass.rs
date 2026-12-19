//@ check-pass
use jillclimb_iterator_state::{Cursor, Position, Start};
pub fn position(cursor: Cursor) -> Position {
    Position::Start(Start::FlatMap(cursor.iterator))
}
