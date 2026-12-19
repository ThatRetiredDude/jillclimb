//@ check-fail
//@ diagnostic-span: 13..31
use willclimb_task::{BranchLabel, Host, Labels, Task};
pub fn retire<H: Host, T: BranchLabel>(
    labels: &mut Labels<H, T>,
    task: &Task<'_, H>,
) {
    let _ = labels.truncate(0);
    //~^ ERROR E0599
}
