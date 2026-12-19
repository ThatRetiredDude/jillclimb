//@ check-fail
//@ diagnostic-span: 5..65
use willclimb_task::{BranchLabel, Host, Interruptible, PendingCallbacks, Task};
pub fn remove<H: Host, T: Interruptible + BranchLabel>(
    s: &mut PendingCallbacks<H, T>, task: &Task<'_, H>, ticket: &T::Ticket
) {
    let _ = s.matches(task, 0, ticket);
    let _ = s.last(task);
    let _: Result<(), willclimb_task::Error> = s.retire(task, 0);
    //~^ ERROR E0308
}
