//@ check-pass
use willclimb::{FuncAddr, Reference};
pub fn target(addr: FuncAddr) -> Reference { Reference::Func(addr) }
