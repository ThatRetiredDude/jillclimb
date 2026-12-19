//@ check-fail
//@ diagnostic-span: 1..18
use jillclimb_heap::PendingGetter;
pub fn retain<T>(saved: PendingGetter<T>) -> PendingGetter<T> {
    let _ = saved.owner();
    saved.owner()
    //~^ ERROR E0308
}
