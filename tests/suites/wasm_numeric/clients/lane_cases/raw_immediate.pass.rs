//@ check-pass
use willclimb_lane::{Lane, LaneIndex, Width};
pub fn select(index: LaneIndex) -> Option<Lane> {
    Width::Byte.lane(index).ok()
}
