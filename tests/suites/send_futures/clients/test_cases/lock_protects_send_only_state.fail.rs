//@ check-fail
//@ diagnostic-span: 13..21
use std::cell::Cell;
fn share<T: Send + Sync>() {}
pub fn lock<H: jillclimb::Runtime>() {
    share::<Cell<u8>>();
    //~^ ERROR E0277
}
