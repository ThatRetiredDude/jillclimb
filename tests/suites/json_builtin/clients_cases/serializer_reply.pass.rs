//@ check-pass
use jillclimb_json_work::{JsonHost, SavedWalk, Work};
pub fn pop<H: JsonHost>(work: &mut Work<H>, saved: SavedWalk) {
    let _ = work.pop_walk(saved);
}
