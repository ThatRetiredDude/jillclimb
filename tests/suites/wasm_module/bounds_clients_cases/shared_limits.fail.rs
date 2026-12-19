//@ check-fail
//@ diagnostic-span: 60..68
use willclimb::module::{MemoryBounds, TableBounds};
pub fn declare() { let _ = MemoryBounds::new_shared(false, 0, None); }
//~^ ERROR E0308
