//@ check-fail
//@ diagnostic-span: 18..28
use jillclimb_json_work::{JsonHost, SavedWalk, Work};
pub fn pop<H: JsonHost>(work: &mut Work<H>, saved: SavedWalk) {
    let _ = work.pop_walk();
    //~^ ERROR E0061
}
