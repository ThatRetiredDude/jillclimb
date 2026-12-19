//@ check-fail
//@ diagnostic-span: 18..54
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::OriginalFunction;
use jillclimb_value::ObjectId;
pub fn bind<H: HeapHost>(heap: &mut Heap<H>, host: &H, payer: &mut jillclimb_policy::Budget,
                        target: OriginalFunction, _id: ObjectId) {
    let _ = heap.initialize_builtin(target.builtin());
    //~^ ERROR E0599
}
