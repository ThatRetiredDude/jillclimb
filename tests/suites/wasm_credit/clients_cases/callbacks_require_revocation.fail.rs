//@ check-fail
//@ diagnostic-span: 13..33
use willclimb_task::{BranchLabel, Host, Interruptible, PendingCallbacks, Task};
pub fn remove<H: Host, T: Interruptible + BranchLabel>(
    s: &mut PendingCallbacks<H, T>, task: &Task<'_, H>, ticket: &T::Ticket
) {
    let _ = s.matches(0, ticket);
    //~^ ERROR E0061
    let _ = s.last(task);
    let _ = s.retire(task, 0);
}
