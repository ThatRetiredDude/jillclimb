//@ check-fail
//@ diagnostic-span: 9..38
use willclimb_task::{Host, Task, Records, RecordHeader};
pub fn read<'h, H: Host, R: RecordHeader>(
    rows: &Records<H, R>, task: &mut Task<'h, H>, other: &mut Task<'h, H>,
) {
    if let Ok(row) = rows.select(task, 0) {
        core::mem::swap(task, other);
        //~^ ERROR E0502
        let _ = row.field(0);
    }
}
