//@ check-fail
//@ diagnostic-span: 9..35
use jillclimb_collection::{CollectionAccess, Collections, Kind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Host};
use jillclimb_value::ObjectId;

pub fn create<H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>>(
    heap: &mut Heap<H>, tables: &mut Collections<H>, host: &H, budget: &mut Budget, proto: ObjectId
) {
    let batch = heap.batch();
    if let Ok(publication) = batch.collections(tables) {
        let _ = publication.owner;
        //~^ ERROR E0616
        let _ = publication.create(host, budget, Kind::Map, proto);
        // after
    }
}
