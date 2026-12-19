//@ check-fail
//@ diagnostic-span: 9..81
use jillclimb_collection::{CollectionAccess, Collections, CollectionId, Kind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Host};
use jillclimb_value::{ObjectId, Value};

pub fn advance<H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>>(
    heap: &mut Heap<H>, host: &H, budget: &mut Budget, tables: &mut Collections<H>,
    cursor: ObjectId, id: CollectionId,
) {
    if let Ok(Some(step)) = heap.collection_step(host, budget, tables, cursor, Kind::Map) {
        let _ = heap.collection_insertion(tables, id, Value::Null, Value::Null);
        //~^ ERROR E0502
        let _ = heap.batch().commit_collection_step(host, budget, step);
        let _ = heap.collection_insertion(tables, id, Value::Null, Value::Null);
    }
}
