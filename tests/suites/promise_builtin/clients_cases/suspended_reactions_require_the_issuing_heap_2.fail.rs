//@ check-fail
//@ diagnostic-span: 5..70
use jillclimb_promise_builtin::Resume;
pub fn check<H: jillclimb_heap::HeapHost>(
    next: &mut Resume, heap: &mut jillclimb_heap::Heap<H>
) {
    if let Ok(owner) = heap.suspend_getter(()) { next.owner = owner };
    //~^ ERROR E0616
}
