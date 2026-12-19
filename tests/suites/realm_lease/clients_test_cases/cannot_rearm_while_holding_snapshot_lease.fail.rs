//@ check-fail
//@ diagnostic-span: 5..46
use jillclimb_realm_lease::{Lock, Slot, SnapshotWait};
pub fn repoll<L: Lock<Slot<u32>>>(slot: &L, waker: &core::task::Waker) -> Option<()> {
    let mut wait = SnapshotWait::new(slot)?;
    let lease = wait.acquire(waker)?;
    let _ = wait.acquire(waker); drop(lease);
    //~^ ERROR E0499
    let _ = wait.acquire(waker);
    Some(())
}
