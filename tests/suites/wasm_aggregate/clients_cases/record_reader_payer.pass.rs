//@ check-pass
use willclimb_task::{Host, Task, Records, RecordHeader};
pub fn read<'h, H: Host, R: RecordHeader>(
    rows: &Records<H, R>, task: &mut Task<'h, H>, other: &mut Task<'h, H>,
) {
    if let Ok(row) = rows.select(task, 0) {
        let _ = other.check();
        let _ = row.field(0);
    }
}
