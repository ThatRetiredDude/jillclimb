//@ check-fail
//@ diagnostic-span: 28..110
use willclimb::Value;
use willclimb_task::{Error, Host, Task};
pub fn publish<H: Host, R: willclimb_task::MutableCells<Cell = willclimb_task::RecordCell>>(
    task: &mut Task<'_, H>, records: &mut willclimb_task::Records<H, R>,
    metadata: R::Metadata,
) -> Result<(usize, R), Error> {
    let target = &mut *records;
    task.record(target, 1, |task, i| { let _ = records.edit(task, 0, 0..1); Ok(Value::I32(i as i32).into()) }, metadata)
    //~^ ERROR E0500
}
