//@ check-fail
//@ diagnostic-span: 5..47
use willclimb_task::{Error, Host, ImportBatch, ImportRows, Task};
pub fn issue<H: Host>(
    rows: &mut ImportRows<H, u32>, task: &mut Task<'_, H>, batch: &ImportBatch,
) -> Result<(), Error> {
    rows.insert_reserved(task, 17).map(|_| ())
    //~^ ERROR E0599
}
