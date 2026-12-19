//@ check-pass
use willclimb_task::{BranchLabel, Host, Labels, Task};
pub fn retire<H: Host, T: BranchLabel>(
    labels: &mut Labels<H, T>,
    task: &Task<'_, H>,
) {
    let _ = labels.retire(task, 0);
}
