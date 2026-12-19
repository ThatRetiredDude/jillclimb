//@ check-fail
//@ diagnostic-span: 18..70
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::OriginalFunction;
use jillclimb_value::ObjectId;
pub fn bind<H: HeapHost>(heap: &mut Heap<H>, host: &H, payer: &mut jillclimb_policy::Budget,
                        target: OriginalFunction, _id: ObjectId) {
    let _ = heap.install_builtin(host, payer, target.builtin(), None);
    //~^ ERROR E0308
}
