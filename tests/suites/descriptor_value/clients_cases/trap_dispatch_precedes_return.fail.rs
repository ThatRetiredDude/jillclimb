//@ check-fail
//@ diagnostic-span: 13..30
use jillclimb_descriptor_read::{Intercept, Resume};
pub fn methods<H: jillclimb_heap::HeapHost>() {
    let _ = Resume::intercept::<H>;
    //~^ ERROR E0599
    let _ = Resume::read::<H>;
}
