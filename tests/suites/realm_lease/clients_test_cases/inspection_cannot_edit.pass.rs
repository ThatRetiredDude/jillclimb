//@ check-pass
use jillclimb_realm_lease::{Lock, Slot, WriteLease};
pub fn read<L: Lock<Slot<u32>> + Sync>(lease: &mut WriteLease<'_, u32, L>) -> Option<u32> {
    let state = lease.inspect().ok()?;
    Some(*state)
}
