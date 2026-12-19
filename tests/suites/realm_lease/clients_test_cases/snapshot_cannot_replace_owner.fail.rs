//@ check-fail
//@ diagnostic-span: 21..74
use jillclimb_realm_lease::{Lock, Owner, Slot, SnapshotEdit};
pub async fn snapshot<L: Lock<Slot<u32>> + Sync>(
    owner: &impl Owner<u32, Lock = L>,
    _other: &impl Owner<u32, Lock = L>,
) -> Option<u32> {
    let mut wait = SnapshotEdit::new(owner)?;
    let mut lease = wait.acquire::<()>(|slot| Ok(slot.is_some()), _other).await.ok()?;
    //~^ ERROR E0061
    lease.inspect().ok().copied()
}
