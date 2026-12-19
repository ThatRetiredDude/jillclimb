//@ check-pass
use willclimb::module::Init;
pub fn expr() {
    let mut roots = Default::default();
    let _ = Init::expression(0, &roots, &roots, &roots);
    let _ = &mut roots;
}
