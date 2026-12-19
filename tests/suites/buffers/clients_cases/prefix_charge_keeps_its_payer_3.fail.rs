//@ check-fail
//@ diagnostic-span: 22..46
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_policy::Budget;
pub async fn bind<H: BufferHost>(host: &H, store: &mut Buffers<H>, budget: &mut Budget,
    previous: BufferId, next: BufferId) -> Option<()> {
    let copy = store.bind_local_shared(budget, Some(previous), next);
    //~^ ERROR E0061
    copy.await.ok()
}
