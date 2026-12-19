//@ check-fail
//@ diagnostic-span: 61..78
use willclimb::{Error, Host};
use willclimb_aggregate::Object;
use willclimb_task::{RecordHeader, Records, Task};

pub fn empty<H: Host>(
    task: &mut Task<'_, H>,
    rows: &mut Records<H, Object>,
    _metadata: <Object as RecordHeader>::Metadata,
) {
    let _ = task.record(rows, 0, |_, _| Err(Error::Argument), (0usize, 0u32));
    //~^ ERROR E0308
}
