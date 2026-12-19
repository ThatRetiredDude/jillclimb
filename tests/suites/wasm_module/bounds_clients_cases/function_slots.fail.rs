//@ check-fail
//@ diagnostic-span: 29..39
use willclimb::module::Func;
pub fn edit(f: &mut Func) { f.slot = 0; }
//~^ ERROR E0616
