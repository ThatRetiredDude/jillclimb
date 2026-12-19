//@ check-fail
//@ diagnostic-span: 13..31
use willclimb_task::{BranchLabel, Host, Labels};
pub fn select<H: Host, T: BranchLabel>(task: &mut willclimb_task::Task<'_, H>, labels: &mut Labels<H, T>, item: T) {
    let _ = labels.rows.last();
    //~^ ERROR E0616
    let _ = labels.put_label(task, item);
}
