//@ check-pass
use jillclimb_heap_storage::{Bound, Storage};
use jillclimb_policy::{Cancellation, Reservation};
pub fn install<T, B: AsRef<[T]>>(host: &impl Cancellation, guard: &mut Reservation<'_>, raw: B) -> Bound<B, T> {
    Bound::bind::<()>(host, guard, raw, 1).unwrap()
}
