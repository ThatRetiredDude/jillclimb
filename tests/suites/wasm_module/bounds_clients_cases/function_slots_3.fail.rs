//@ check-fail
//@ diagnostic-span: 29..42
use willclimb::module::Func;
pub fn edit(f: &mut Func) { f.body = None; }
//~^ ERROR E0616
