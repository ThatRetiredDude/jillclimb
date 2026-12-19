//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
pub async fn bind<H: BufferHost>(host: &H, store: &mut Buffers<H>, budget: &mut Budget,
    previous: BufferId, next: BufferId) -> Option<()> {
    let copy = store.bind_local_shared(host, budget, Some(previous), next);
    budget.invalidate(); copy.await.ok()
    //~^ ERROR E0499
}
