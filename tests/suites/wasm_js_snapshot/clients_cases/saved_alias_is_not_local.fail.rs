//@ check-fail
//@ diagnostic-span: 13..31
use jillclimb::{Realm, Runtime, SavedObject};
pub fn claim<J: Runtime>(realm: &Realm<'_, J>, saved: SavedObject) {
    let _ = realm.claim(saved);
    //~^ ERROR E0308
}
