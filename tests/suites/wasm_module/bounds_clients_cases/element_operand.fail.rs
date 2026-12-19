//@ check-fail
//@ diagnostic-span: 33..53
use willclimb::module::Init;
pub fn expr() {
    let roots = Default::default();
    let _ = Init::expression(0, &roots, &roots, None);
    //~^ ERROR E0308
}
