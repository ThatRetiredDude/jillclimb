//@ check-pass
use std::cell::Cell;
use std::convert::Infallible;

use jillclimb::{Atom, SnapshotReader};

struct Input<T>(T);
impl SnapshotReader for Input<Cell<u8>> {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(Some(Atom::U8(self.0.get())))
    }
}
