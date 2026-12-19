//@ check-fail
//@ diagnostic-span: 5..47
use jillclimb_policy::{Budget, Cancellation, FrameAdmission, Stop, live};
pub fn admit<'a>(budget: &'a mut Budget, host: &impl Cancellation)
    -> Result<FrameAdmission<'a>, Stop> {
    let _ = live::Frames;
    budget.reserve_live(host, live::Frames, 0)
    //~^ ERROR E0308
}
