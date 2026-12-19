//@ check-fail
//@ diagnostic-span: 57..69
use willclimb::{FuncAddr, Reference};
pub fn target(addr: FuncAddr) -> Reference { Reference::Func(addr.0) }
//~^ ERROR E0308
