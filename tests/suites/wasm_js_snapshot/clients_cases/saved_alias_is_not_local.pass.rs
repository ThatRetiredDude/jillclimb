//@ check-pass
use jillclimb::{Realm, Runtime, SavedObject};
pub fn claim<J: Runtime>(realm: &Realm<'_, J>, saved: SavedObject) {
    let _ = realm.restored_value(saved);
}
