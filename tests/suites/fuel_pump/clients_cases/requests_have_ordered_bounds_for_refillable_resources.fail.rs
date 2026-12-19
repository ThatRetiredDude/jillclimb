//@ check-fail
//@ diagnostic-span: 38..65
use jillclimb::{Refillable, Request};
pub fn shortfall() -> Option<willclimb::Request> {
    let request = Request::shortfall(willclimb::Resource::Frames, 1, 3)?;
    //~^ ERROR E0308
    Some(request)
}
