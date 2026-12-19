//@ check-fail
//@ diagnostic-span: 17..48
use willclimb_task::{Host, RecordHeader, Records, Task, Values, Error};
pub fn fields<'a, H: Host, R: RecordHeader>(
    records: &'a Records<H, R>,
    task: &'a Task<'_, H>,
) {
    let _read = |store| -> Result<(R::Metadata, Values<'a>), Error> {
        records.host_payload(task, store, 0..2)
        //~^ ERROR E0308
    };
}
