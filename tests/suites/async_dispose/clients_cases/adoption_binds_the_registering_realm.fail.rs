//@ check-fail
//@ diagnostic-span: 23..53
use jillclimb_disposal::Method;
use jillclimb_heap::Capture;
pub fn register(closure: Method) -> Option<Capture> {
    if let Method::Adopt { method, value, realm } = closure {
        Some(Capture::Adopt { method, value, realm })
        //~^ ERROR E0559
    } else { None }
}
