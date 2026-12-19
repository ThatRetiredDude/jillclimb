//@ check-fail
//@ diagnostic-span: 16..48
use willclimb::Host;
use willclimb_validation::Validated;
pub fn images<H: Host>(a: &mut Validated<H>, b: &mut Validated<H>) {
    core::mem::swap(&mut a.image, &mut b.image);
    //~^ ERROR E0616
    //~| ERROR E0616
}
