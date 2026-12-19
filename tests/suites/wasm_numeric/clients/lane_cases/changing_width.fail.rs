//@ check-fail
//@ diagnostic-span: 5..32
use willclimb_lane::{Lane, Width};
pub fn select(mut lane: Lane) -> Lane {
    lane.width = Width::Double;
    //~^ ERROR E0616
    lane
}
