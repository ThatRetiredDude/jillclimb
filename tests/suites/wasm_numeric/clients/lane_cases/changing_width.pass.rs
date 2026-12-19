//@ check-pass
use willclimb_lane::{Lane, Width};
pub fn select(mut lane: Lane) -> Lane {
    let _ = &mut lane;
    lane
}
