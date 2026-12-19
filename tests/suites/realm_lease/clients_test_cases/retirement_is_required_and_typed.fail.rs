//@ check-fail
//@ diagnostic-span: 21..60
use jillclimb_realm_lease::{Lock, Owner, WriteLease};
pub fn abandon<L: Lock<jillclimb_realm_lease::Slot<u32>> + Sync>(_slot: &L, agent: &impl Owner<u32, Lock = L>, _other: &impl Owner<i32>) -> Option<()> {
    let mut lease = WriteLease::<u32, L>::new(agent, _slot)?;
    //~^ ERROR E0061
    let (value, changes) = lease.edit()?;
    changes.mark();
    *value = 7;
    Some(())
}
