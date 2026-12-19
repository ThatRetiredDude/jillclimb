//@ check-pass
use willclimb_task::{Error, Host, ImportBatch, ImportRows, Task};
pub fn issue<H: Host>(
    rows: &mut ImportRows<H, u32>, task: &mut Task<'_, H>, batch: &ImportBatch,
) -> Result<(), Error> {
    rows.collect(task, batch, 17)
}
