//@ check-pass
use jillclimb_realm_lease::{Lock, ReadLease, WriteLease};
pub fn transfer<T: Send, L: Lock<jillclimb_realm_lease::Slot<T>> + Sync>(slot: &L, agent: &impl jillclimb_realm_lease::Owner<T, Lock = L>) {
    fn movable(_: impl Send) {}
    movable(ReadLease::new(slot));
    movable(WriteLease::new(agent));
    let _ = <L as Lock<jillclimb_realm_lease::Slot<T>>>::occupied;
}
