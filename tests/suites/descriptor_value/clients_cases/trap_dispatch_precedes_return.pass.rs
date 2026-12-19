//@ check-pass
use jillclimb_descriptor_read::{Intercept, Resume};
pub fn methods<H: jillclimb_heap::HeapHost>() {
    let _ = Intercept::intercept::<H>;
    let _ = Resume::read::<H>;
}
