//@ check-fail
//@ diagnostic-span: 13..26
use willclimb_task::{Error, Host, RecordHeader, Records, Task};
pub fn count<H: Host, R: RecordHeader>(
    task: &mut Task<'_, H>, records: &Records<H, R>,
) -> Result<usize, Error> {
    records.rows().get(0)?;
    //~^ ERROR E0061
    let cells = records.cells(task)?;
    Ok(cells.len())
}
