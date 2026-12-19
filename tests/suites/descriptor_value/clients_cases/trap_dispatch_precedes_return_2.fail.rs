//@ check-fail
//@ diagnostic-span: 13..28
use jillclimb_descriptor_read::{Intercept, Resume};
pub fn methods<H: jillclimb_heap::HeapHost>() {
    let _ = Intercept::intercept::<H>;
    let _ = Intercept::read::<H>;
    //~^ ERROR E0599
}
