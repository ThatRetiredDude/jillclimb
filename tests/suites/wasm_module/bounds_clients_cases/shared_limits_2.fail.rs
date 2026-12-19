//@ check-fail
//@ diagnostic-span: 28..51
use willclimb::module::{MemoryBounds, TableBounds};
pub fn declare() { let _ = TableBounds::new_shared(false, 0, 0); }
//~^ ERROR E0599
