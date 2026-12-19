//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_heap_storage::{Bound, Storage};
use jillclimb_policy::{Cancellation, Reservation};
pub fn install<T, B: AsRef<[T]>>(host: &impl Cancellation, guard: &mut Reservation<'_>, raw: B) -> Bound<B, T> {
    Storage::accepted(raw, 1)
    //~^ ERROR E0308
}
