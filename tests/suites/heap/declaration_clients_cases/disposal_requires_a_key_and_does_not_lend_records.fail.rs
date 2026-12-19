//@ check-fail
//@ diagnostic-span: 40..51
use jillclimb_heap::{DisposalKey, Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn finish<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, key: DisposalKey, id: ObjectId
) {
    let _ = id;
    let _ = heap.finish_disposal(host, budget, id, Ok(()));
    //~^ ERROR E0308
}
