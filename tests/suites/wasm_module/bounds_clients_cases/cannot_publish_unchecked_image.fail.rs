//@ check-fail
//@ diagnostic-span: 1..52
use willclimb::Host;
use willclimb_validation::Validated;
pub fn publish<H: Host>(code: Validated<H>) -> Validated<H> {
    Validated { sizes: Default::default(), ..code }
    //~^ ERROR E0451
}
