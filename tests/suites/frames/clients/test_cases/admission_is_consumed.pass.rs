//@ check-pass
use jillclimb::Activation;
use jillclimb_frames::JobFrame;
type Admission = <Activation as JobFrame>::JobContext;
pub fn pair(first: Admission, second: Admission) -> [Activation; 2] {
    [Activation::job(first), Activation::job(second)]
}
