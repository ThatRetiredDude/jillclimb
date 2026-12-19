//@ check-pass
use willclimb::Host;
use willclimb_validation::Validated;
pub fn images<H: Host>(a: &mut Validated<H>, b: &mut Validated<H>) {
    core::mem::swap(a, b);
}
