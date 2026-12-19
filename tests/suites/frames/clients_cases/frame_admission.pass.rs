//@ check-pass
use jillclimb_policy::{Budget, Cancellation, FrameAdmission, Stop, live};
pub fn admit<'a>(budget: &'a mut Budget, host: &impl Cancellation)
    -> Result<FrameAdmission<'a>, Stop> {
    let _ = live::Frames;
    FrameAdmission::resume(budget, host, 0)
}
