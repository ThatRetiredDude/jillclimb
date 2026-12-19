//@ check-pass
use jillclimb_heap::PendingGetter;
pub fn retain<T>(saved: PendingGetter<T>) -> PendingGetter<T> {
    let _ = saved.owner();
    saved
}
