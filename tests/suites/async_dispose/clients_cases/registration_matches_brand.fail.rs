//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_disposal::{Action, Method};
use jillclimb_heap::{Capture, Registration, ResourceRoot};
pub fn capture(root: ResourceRoot<Method>, method: Capture) -> Registration {
    let _ = root.owner; Registration::Sync(root, method)
    //~^ ERROR E0616
}
