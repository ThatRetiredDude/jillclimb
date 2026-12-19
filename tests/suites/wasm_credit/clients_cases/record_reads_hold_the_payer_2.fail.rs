//@ check-fail
//@ diagnostic-span: 5..50
use willclimb_task::{Error, Host, RecordHeader, Records, Task};
pub fn count<H: Host, R: RecordHeader>(
    task: &mut Task<'_, H>, records: &Records<H, R>,
) -> Result<usize, Error> {
    records.rows().get(task, 0)?;
    let cells = records.cells(task)?;
    let _charge = task.charge(1); Ok(cells.len())
    //~^ ERROR E0502
}
