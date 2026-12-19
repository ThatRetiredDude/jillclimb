//@ check-pass
use willclimb::Value;
use willclimb_task::{Error, Host, Records};
pub fn read<H: Host, R: willclimb_task::RecordHeader>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<Value, Error> {
    records.cell(task, 0)
}
