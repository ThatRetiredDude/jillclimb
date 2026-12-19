//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
use jillclimb_typed_array::Transfer;
pub async fn transfer<H: BufferHost>(host: &H, store: &mut Buffers<H>,
    budget: &mut Budget, source: BufferId) -> Option<BufferId> {
    let plan = store.transfer(host, source, None, Transfer::Preserve).ok()?;
    let pending = plan.prepare(budget).await.ok()?;
    pending.commit().ok()
}
