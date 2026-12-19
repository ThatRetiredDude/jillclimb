//@ check-pass
use jillclimb_shared_wait::{Agent, Participant};
pub fn view<'a>(p: &mut Participant<'a>, _peer: &'a Agent<'a>) {
    let _ = p.agent();
}
