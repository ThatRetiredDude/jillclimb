//@ check-pass
use willclimb::module::{MemoryBounds, TableBounds};
pub fn declare() { let _ = MemoryBounds::new_shared(false, 0, 0); }
