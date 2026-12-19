//@ check-fail
//@ diagnostic-span: 13..44
use willclimb_task::{BranchLabel, Host, Labels};
pub fn select<H: Host, T: BranchLabel>(task: &mut willclimb_task::Task<'_, H>, labels: &mut Labels<H, T>, item: T) {
    let _ = labels.target(0);
    let _ = labels.put_label(task, 0, item);
    //~^ ERROR E0061
}
