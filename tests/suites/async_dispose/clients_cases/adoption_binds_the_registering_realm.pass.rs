//@ check-pass
use jillclimb_disposal::Method;
use jillclimb_heap::Capture;
pub fn register(closure: Method) -> Option<Capture> {
    if let Method::Adopt { method, value, realm } = closure {
        Some(Capture::Adopt { method, value })
    } else { None }
}
