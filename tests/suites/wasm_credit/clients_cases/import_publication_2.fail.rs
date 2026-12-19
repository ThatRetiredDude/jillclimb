//@ check-fail
//@ diagnostic-span: 5..27
use willclimb_task::{Error, Host, ImportBatch, ImportRows, Task};
pub fn issue<H: Host>(
    rows: &mut ImportRows<H, u32>, task: &mut Task<'_, H>, batch: &ImportBatch,
) -> Result<(), Error> {
    rows.collect(task, 17)
    //~^ ERROR E0061
}
