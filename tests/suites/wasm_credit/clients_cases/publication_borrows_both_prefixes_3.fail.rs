//@ check-fail
//@ diagnostic-span: 35..105
use willclimb::Value;
use willclimb_task::{Error, Host, Task};
pub fn publish<H: Host, R: willclimb_task::MutableCells<Cell = willclimb_task::RecordCell>>(
    task: &mut Task<'_, H>, records: &mut willclimb_task::Records<H, R>,
    metadata: R::Metadata,
) -> Result<(usize, R), Error> {
    let target = &mut *records;
    task.record(target, 1, |_, i| Ok(Value::I32(i as i32).into()), |span| R::from_parts(metadata, span))
    //~^ ERROR E0308
}
