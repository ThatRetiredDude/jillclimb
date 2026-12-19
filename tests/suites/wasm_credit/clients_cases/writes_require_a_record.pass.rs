//@ check-pass
use willclimb::Value;
use willclimb_task::{Error, Host, MutableCells, Records};
pub fn write<H: Host, R: MutableCells>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<(), Error> {
    records.edit(task, 0, 0..1)?.fill_with(|_| Ok(Value::I32(1)))?;
    Ok(())
}
