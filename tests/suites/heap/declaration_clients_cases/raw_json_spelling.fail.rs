//@ check-fail
//@ diagnostic-span: 9..34
use jillclimb_heap::{OwnedHeap, HeapHost, RawJsonId};
use jillclimb_policy::Budget;
pub async fn publish<H: HeapHost>(
    heap: &mut OwnedHeap<H>, host: &H, budget: &mut Budget, id: RawJsonId
) {
    if let Ok(wrapper) = heap.parse_raw_json(id.string(), || Ok(())).await {
        *heap = OwnedHeap::new();
        //~^ ERROR E0506
        let _ = wrapper.publish(host, budget).await;
    }
}
