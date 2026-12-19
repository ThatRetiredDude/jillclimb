//@ check-fail
//@ diagnostic-span: 56..92
use jillclimb_gc::RequestIndices;
pub fn take(indices: RequestIndices) -> RequestIndices { RequestIndices::initial(indices) }
//~^ ERROR E0308
