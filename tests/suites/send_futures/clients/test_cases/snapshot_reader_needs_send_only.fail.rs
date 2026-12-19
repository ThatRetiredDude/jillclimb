//@ check-fail
//@ diagnostic-span: 25..53
use std::cell::Cell;
use std::convert::Infallible;

use jillclimb::{Atom, SnapshotReader};

struct Input<T>(T);
impl SnapshotReader for Input<std::rc::Rc<Cell<u8>>> {
//~^ ERROR E0277
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(Some(Atom::U8(self.0.get())))
    }
}
