//@ check-fail
//@ diagnostic-span: 9..48
use jillclimb_collection::{CollectionAccess, CollectionId, Collections};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Host};
use jillclimb_value::Value;

pub async fn insert<H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>>(
    heap: &mut Heap<H>, tables: &mut Collections<H>, host: &H, budget: &mut Budget, id: CollectionId
) {
    if let Ok(write) = heap.collection_insertion(tables, id, Value::Null, Value::Null) {
        let _ = tables.clear(host, budget, id);
        //~^ ERROR E0499
        let _ = write.put(host, budget).await;
    }
}
