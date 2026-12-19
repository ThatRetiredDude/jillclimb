//@ check-fail
//@ diagnostic-span: 5..29
use std::convert::Infallible;
use jillclimb::{BindError, Policy, Realm, Runtime, WaitQueue, WaitSlot};

pub fn enroll<H: Runtime + jillclimb::ImportHost>(host: &H) -> Result<(), BindError<Infallible>> {
    let mut slots = [WaitSlot::default()];
    let mut spare = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let other = WaitQueue::new(&mut spare);
    let mut realm = Realm::new(host, &Policy::default());
    (&realm).join_wait_queue(&queue)?;
    //~^ ERROR E0596
    drop(realm); drop(queue);
    drop(other);
    Ok(())
}
