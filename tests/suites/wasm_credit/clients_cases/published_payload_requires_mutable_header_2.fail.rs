//@ check-fail
//@ diagnostic-span: 5..90
use willclimb::Value;
use willclimb_task::{Error, Host, Records};
pub fn read<H: Host, R: willclimb_task::RecordHeader>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<Value, Error> {
    records.edit(task, 0, 0..1)?.fill_with(|_| Ok(Value::I32(1)))?; records.cell(task, 0)
    //~^ ERROR E0599
}
