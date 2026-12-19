//@ check-pass
use jillclimb_promise_builtin::Resume;
pub fn check<H: jillclimb_heap::HeapHost>(
    next: &mut Resume, heap: &mut jillclimb_heap::Heap<H>
) {
    let _ = next.is_internal_handler(heap);
}
