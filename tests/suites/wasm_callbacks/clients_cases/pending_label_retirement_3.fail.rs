//@ check-fail
//@ diagnostic-span: 13..48
use willclimb_task::{BranchLabel, Host, Labels, Task};
pub fn retire<H: Host, T: BranchLabel>(
    labels: &mut Labels<H, T>,
    task: &Task<'_, H>,
) {
    let _ = labels.truncate_after(0, || Ok(()));
    //~^ ERROR E0624
}
