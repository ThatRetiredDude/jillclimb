//@ check-fail
//@ diagnostic-span: 5..18
use jillclimb_frames::Deferred;

pub fn forward(token: Deferred<()>) -> Deferred<()> {
    token.clone()
    //~^ ERROR E0599
}
