//@ check-fail
//@ diagnostic-span: 27..61
use willclimb::module::{MemoryBounds, Table, TableBounds};
pub fn set(t: &mut Table, b: MemoryBounds) { t.bounds = b; }
//~^ ERROR E0308
