//@ check-pass
use jillclimb::{Refillable, Request};
pub fn shortfall() -> Option<willclimb::Request> {
    let request = Request::shortfall(Refillable::Fuel, 1, 3)?;
    Some(request)
}
