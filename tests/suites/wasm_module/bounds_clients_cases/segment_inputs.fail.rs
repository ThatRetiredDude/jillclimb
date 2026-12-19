//@ check-fail
//@ diagnostic-span: 9..43
use willclimb::module::Mode;
pub fn offset(mode: &mut Mode) {
    if let Mode::Active(target) = mode {
        target.inputs = Default::default();
        //~^ ERROR E0616
    }
}
