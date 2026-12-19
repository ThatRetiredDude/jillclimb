//@ check-fail
//@ diagnostic-span: 5..60
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
use jillclimb_typed_array::Transfer;
pub async fn transfer<H: BufferHost>(host: &H, store: &mut Buffers<H>,
    budget: &mut Budget, source: BufferId) -> Option<BufferId> {
    let plan = store.transfer(host, source, None, Transfer::Preserve).ok()?;
    store.detach(host, budget, source).ok()?; let pending = plan.prepare(budget).await.ok()?;
    //~^ ERROR E0499
    pending.commit().ok()
}
