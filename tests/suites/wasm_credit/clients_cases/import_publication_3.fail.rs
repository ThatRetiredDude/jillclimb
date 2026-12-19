//@ check-fail
//@ diagnostic-span: 5..35
use willclimb_task::{Error, Host, ImportBatch, ImportRows, Task};
pub fn issue<H: Host>(
    rows: &mut ImportRows<H, u32>, task: &mut Task<'_, H>, batch: &ImportBatch,
) -> Result<(), Error> {
    rows.edit(task, 0).map(|_| ())
    //~^ ERROR E0599
}
