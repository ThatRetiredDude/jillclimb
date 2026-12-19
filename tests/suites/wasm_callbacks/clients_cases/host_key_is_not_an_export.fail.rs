//@ check-fail
//@ diagnostic-span: 46..62
use willclimb::{Binding, Extern, FuncAddr};
pub fn export(address: FuncAddr) -> Extern { Binding::Host(0) }
//~^ ERROR E0308
