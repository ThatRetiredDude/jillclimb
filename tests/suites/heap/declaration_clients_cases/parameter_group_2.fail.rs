//@ check-fail
//@ diagnostic-span: 9..27
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, StringId};

pub fn link<H: HeapHost>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, owner: ObjectId, key: StringId,
) {
    if let Ok(mut map) = heap.parameter_map(owner, 1) {
        map.owner = owner;
        //~^ ERROR E0616
        let _ = map.link(host, budget, key);
    }
}
