//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_realm_lease::{Lock, Slot, WriteLease};
pub fn read<L: Lock<Slot<u32>> + Sync>(lease: &mut WriteLease<'_, u32, L>) -> Option<u32> {
    let state = lease.inspect().ok()?;
    *state = 1; Some(*state)
    //~^ ERROR E0594
}
