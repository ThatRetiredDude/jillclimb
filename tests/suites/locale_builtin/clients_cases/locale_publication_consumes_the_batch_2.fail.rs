//@ check-fail
//@ diagnostic-span: 5..67
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::StringId;
pub fn create<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, tag: StringId,
) {
    let batch = heap.batch();
    drop(batch.commit_locale(host, budget, tag, None)); drop(batch.commit_locale(host, budget, tag, None));
    //~^ ERROR E0382
}
