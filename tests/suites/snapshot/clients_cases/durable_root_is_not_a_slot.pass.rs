//@ check-pass
use jillclimb_snapshot::{RestoredObjects, SavedObject};
pub fn claim(table: RestoredObjects, root: SavedObject) {
    let _ = table.resolve(root);
}
