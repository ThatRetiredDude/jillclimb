//@ check-fail
//@ diagnostic-span: 13..20
use willclimb_task::{BranchLabel, Host, Interruptible, PendingCallbacks, Task};
pub fn remove<H: Host, T: Interruptible + BranchLabel>(
    s: &mut PendingCallbacks<H, T>, task: &Task<'_, H>, ticket: &T::Ticket
) {
    let _ = s.matches(task, 0, ticket);
    let _ = s.last(task);
    let _ = s.pop();
    //~^ ERROR E0599
}
