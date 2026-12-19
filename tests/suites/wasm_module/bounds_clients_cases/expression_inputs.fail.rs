//@ check-fail
//@ diagnostic-span: 5..38
use willclimb::module::Init;
pub fn expr() {
    let mut roots = Default::default();
    let _ = Init::expression(0, &roots, &roots, &roots);
    roots.inputs = Default::default();
    //~^ ERROR E0616
}
