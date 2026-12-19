//@ check-fail
//@ diagnostic-span: 5..50
use jillclimb_collection::{CollectionId, CollectionIterator, CollectionSlot, KeyedTables, Mode};

pub fn keys(tables: &KeyedTables<Vec<CollectionSlot>, ()>, id: CollectionId) -> Option<CollectionIterator> {
    Some(CollectionIterator::new(id, Mode::Keys))
    //~^ ERROR E0624
}
