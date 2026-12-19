//@ check-fail
//@ diagnostic-span: 24..42
use willclimb_task::{BranchLabel, Host, Interruptible, PendingCallbacks, Task};
pub async fn append<H: Host, T: Interruptible + BranchLabel>(
    s: &mut PendingCallbacks<H, T>, task: &mut Task<'_, H>, row: T, request: T::Request
) {
    let _ = row;
    let _: T::Ticket = s.issue(task, row).await.unwrap();
    //~^ ERROR E0308
}
