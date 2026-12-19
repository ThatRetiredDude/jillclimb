//@ check-fail
//@ diagnostic-span: 17..31
use jillclimb::Activation;
use jillclimb_frames::JobFrame;
pub fn dispatch(
    admitted: <Activation as JobFrame>::JobContext,
    _recorded: jillclimb_jobs::JobContext,
) -> Activation {
    Activation::job(_recorded)
    //~^ ERROR E0308
}
