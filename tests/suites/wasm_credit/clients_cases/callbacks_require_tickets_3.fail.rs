//@ check-fail
//@ diagnostic-span: 5..57
use willclimb_task::{BranchLabel, Host, Interruptible, PendingCallbacks, Task};
pub async fn append<H: Host, T: Interruptible + BranchLabel>(
    s: &mut PendingCallbacks<H, T>, task: &mut Task<'_, H>, row: T, request: T::Request
) {
    let _ = row;
    let _: usize = s.issue(task, request).await.unwrap();
    //~^ ERROR E0308
}
