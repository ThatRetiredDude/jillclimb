//@ check-fail
//@ diagnostic-span: 48..56
pub fn inspect(id: &mut willclimb::MemoryId) { id.0 = 0; }
//~^ ERROR E0616
