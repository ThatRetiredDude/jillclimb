//@ check-fail
//@ diagnostic-span: 9..29
use jillclimb_heap::{Disposable, Resources};
pub fn capture(stack: Disposable) {
    if let Resources::Async(root) = stack.resources() {
        let _ = root.head();
        //~^ ERROR E0599
    }
}
