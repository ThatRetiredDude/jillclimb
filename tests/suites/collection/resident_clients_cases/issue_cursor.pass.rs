//@ check-pass
use jillclimb_collection::{CollectionId, CollectionIterator, CollectionSlot, KeyedTables, Mode};

pub fn keys(tables: &KeyedTables<Vec<CollectionSlot>, ()>, id: CollectionId) -> Option<CollectionIterator> {
    tables.iterator(id, Mode::Keys).ok().map(|(_, cursor)| cursor)
}
