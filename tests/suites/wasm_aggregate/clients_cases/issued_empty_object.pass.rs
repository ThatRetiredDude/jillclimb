//@ check-pass
use willclimb::{Error, Host};
use willclimb_aggregate::Object;
use willclimb_task::{RecordHeader, Records, Task};

pub fn empty<H: Host>(
    task: &mut Task<'_, H>,
    rows: &mut Records<H, Object>,
    _metadata: <Object as RecordHeader>::Metadata,
) {
    let _ = task.record(rows, 0, |_, _| Err(Error::Argument), _metadata);
}
