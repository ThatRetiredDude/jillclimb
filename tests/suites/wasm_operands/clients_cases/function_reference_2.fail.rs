//@ check-fail
//@ diagnostic-span: 57..91
use willclimb::{FuncAddr, Reference};
pub fn target(addr: FuncAddr) -> Reference { Reference::Func(willclimb::TableAddr(addr.0)) }
//~^ ERROR E0308
