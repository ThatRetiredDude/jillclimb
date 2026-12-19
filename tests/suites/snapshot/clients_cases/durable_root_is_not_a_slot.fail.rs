//@ check-fail
//@ diagnostic-span: 13..31
use jillclimb_snapshot::{RestoredObjects, SavedObject};
pub fn claim(table: RestoredObjects, root: SavedObject) {
    let _ = table.legacy(root);
    //~^ ERROR E0308
}
