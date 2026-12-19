//@ check-pass
use jillclimb_heap::{Disposable, Resources};
pub fn capture(stack: Disposable) {
    if let Resources::Async(root) = stack.resources() {
        let _ = root;
    }
}
