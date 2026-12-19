//@ check-pass
use willclimb::module::Mode;
pub fn offset(mode: &mut Mode) {
    if let Mode::Active(target) = mode {
        let _ = target.offset();
    }
}
