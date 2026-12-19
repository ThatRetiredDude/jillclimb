//@ check-pass
use jillclimb_heap::{OwnedHeap, HeapHost, RawJsonId};
use jillclimb_policy::Budget;
pub async fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, id: RawJsonId
) {
    if let Ok(wrapper) = heap.parse_raw_json(id.string(), || Ok(())).await {
        // edit
        let _ = wrapper.publish(host, budget).await;
    }
}
