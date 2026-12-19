//@ check-pass
use jillclimb_policy::{Fault, Reservation};
pub fn replace<T>(guard: Reservation<'_>, dst: &mut T, next: T, old: usize)
    -> Result<(), Fault<()>> {
    guard.replace_storage(dst, next, old)
}
