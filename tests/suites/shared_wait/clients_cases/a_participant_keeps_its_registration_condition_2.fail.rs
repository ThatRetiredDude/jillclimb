//@ check-fail
//@ diagnostic-span: 5..21
use jillclimb_shared_wait::{Agent, Participant};
pub fn view<'a>(p: &mut Participant<'a>, _peer: &'a Agent<'a>) {
    p.first = false;
    //~^ ERROR E0616
}
