//@ check-fail
//@ diagnostic-span: 18..39
use jillclimb_promise_builtin::Resume;
pub fn check<H: jillclimb_heap::HeapHost>(
    next: &mut Resume, heap: &mut jillclimb_heap::Heap<H>
) {
    let _ = next.is_internal_handler();
    //~^ ERROR E0061
}
