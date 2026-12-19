//@ check-fail
//@ diagnostic-span: 30..78
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};
pub fn recompile<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget,
    id: ObjectId, source: StringId, flags: StringId,
    _write: (ObjectId, PropertyKey, Value)
) {
    if let Ok(_kind) = heap.kind(id) {
        let _ = heap.batch().commit_set_kind(host, budget, _write, id, _kind);
        //~^ ERROR E0599
    }
}
