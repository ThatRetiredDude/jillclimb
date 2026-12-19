//@ check-fail
//@ diagnostic-span: 29..37
use willclimb::module::Func;
pub fn edit(f: &mut Func) { f.ty = 0; }
//~^ ERROR E0616
