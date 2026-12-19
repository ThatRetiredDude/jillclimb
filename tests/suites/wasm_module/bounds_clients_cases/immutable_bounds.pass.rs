//@ check-pass
use willclimb::module::MemoryBounds;
pub fn edit(b: &mut MemoryBounds) { let _ = b.minimum(); }
