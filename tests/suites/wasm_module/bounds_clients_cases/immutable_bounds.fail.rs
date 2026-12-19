//@ check-fail
//@ diagnostic-span: 37..53
use willclimb::module::MemoryBounds;
pub fn edit(b: &mut MemoryBounds) { b.min = u64::MAX; }
//~^ ERROR E0616
