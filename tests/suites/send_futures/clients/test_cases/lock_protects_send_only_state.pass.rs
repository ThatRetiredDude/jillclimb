//@ check-pass
use std::cell::Cell;
fn share<T: Send + Sync>() {}
pub fn lock<H: jillclimb::Runtime>() {
    share::<H::Lock<Cell<u8>>>();
}
