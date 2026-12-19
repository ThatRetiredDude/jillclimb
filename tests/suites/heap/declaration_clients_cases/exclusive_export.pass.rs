//@ check-pass
use jillclimb_heap::{HeapHost, OwnedHeap};
use jillclimb_policy::Budget;
use jillclimb_value::{ExportId, Value};

pub fn initialize<H: HeapHost>(
    heap: &mut OwnedHeap<H>, other: &mut OwnedHeap<H>, host: &H, budget: &mut Budget,
    id: ExportId, owner: u32
) {
    let Ok(edit) = heap.edit_export(id, owner) else { return };
    if !edit.initialized() {
        // before
        let _ = edit.set(host, budget, Value::Undefined);
        // after
    }
}
