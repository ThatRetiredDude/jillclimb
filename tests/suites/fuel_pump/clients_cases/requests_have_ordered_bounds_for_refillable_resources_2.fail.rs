//@ check-fail
//@ diagnostic-span: 5..93
use jillclimb::{Refillable, Request};
pub fn shortfall() -> Option<willclimb::Request> {
    let request = Request::shortfall(Refillable::Fuel, 1, 3)?;
    let mut request = request; request.minimum = core::num::NonZeroUsize::MAX; Some(request)
    //~^ ERROR E0616
}
