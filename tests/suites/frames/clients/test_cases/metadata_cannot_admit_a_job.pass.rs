//@ check-pass
use jillclimb::Activation;
use jillclimb_frames::JobFrame;
pub fn dispatch(
    admitted: <Activation as JobFrame>::JobContext,
    _recorded: jillclimb_jobs::JobContext,
) -> Activation {
    Activation::job(admitted)
}
