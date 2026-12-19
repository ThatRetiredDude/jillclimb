//@ check-fail
//@ diagnostic-span: 24..43
use jillclimb_disposal::{Action, Method};
use jillclimb_heap::{Capture, Registration, ResourceRoot};
pub fn capture(root: ResourceRoot<Method>, method: Capture) -> Registration {
    Registration::Sync(root, Action::Empty)
    //~^ ERROR E0308
}
