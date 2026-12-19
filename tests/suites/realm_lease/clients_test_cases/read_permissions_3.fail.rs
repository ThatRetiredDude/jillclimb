//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_realm_lease::{Lock, ReadLease};
pub fn read<L: Lock<jillclimb_realm_lease::Slot<u32>>>(slot: &L) -> Option<u32> {
    let lease = ReadLease::new(slot)?;
    let value = lease.state()?;
    drop(lease); Some(*value)
    //~^ ERROR E0505
}
