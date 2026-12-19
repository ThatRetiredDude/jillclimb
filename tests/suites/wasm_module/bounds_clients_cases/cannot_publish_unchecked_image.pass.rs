//@ check-pass
use willclimb::Host;
use willclimb_validation::Validated;
pub fn publish<H: Host>(code: Validated<H>) -> Validated<H> {
    code
}
