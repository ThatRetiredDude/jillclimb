//@ check-fail
//@ diagnostic-span: 41..90
use willclimb::{Error, Host};
use willclimb_aggregate::Object;
use willclimb_task::{RecordHeader, Records, Task};

pub fn put<H: Host>(
    task: &mut Task<'_, H>,
    rows: &mut Records<H, Object>,
    metadata: <Object as RecordHeader>::Metadata,
    cell: <Object as RecordHeader>::Cell,
) {
    let mut cell = Some(cell);
    let _ = task.record(rows, 1, |_, _| cell.take().map(willclimb_task::RecordCell::from).ok_or(Error::Argument), metadata);
    //~^ ERROR E0308
}
