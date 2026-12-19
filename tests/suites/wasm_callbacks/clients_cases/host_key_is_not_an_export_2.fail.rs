//@ check-fail
//@ diagnostic-span: 46..61
use willclimb::{Binding, Extern, FuncAddr};
pub fn export(address: FuncAddr) -> Extern { Extern::Host(0) }
//~^ ERROR E0599
