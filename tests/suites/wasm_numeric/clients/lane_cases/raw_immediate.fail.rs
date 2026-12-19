//@ check-fail
//@ diagnostic-span: 5..16
use willclimb_lane::{Lane, LaneIndex, Width};
pub fn select(index: LaneIndex) -> Option<Lane> {
    Some(index)
    //~^ ERROR E0308
}
