//@ check-pass
use jillclimb_frames::Deferred;

pub fn forward(token: Deferred<()>) -> Deferred<()> {
    token
}
