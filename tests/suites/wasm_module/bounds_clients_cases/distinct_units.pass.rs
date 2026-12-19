//@ check-pass
use willclimb::module::{MemoryBounds, Table, TableBounds};
pub fn set(t: &mut Table, b: TableBounds) { t.bounds = b; }
