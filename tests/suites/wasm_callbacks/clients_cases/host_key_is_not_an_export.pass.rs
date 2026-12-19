//@ check-pass
use willclimb::{Binding, Extern, FuncAddr};
pub fn export(address: FuncAddr) -> Extern { Extern::Func(address) }
