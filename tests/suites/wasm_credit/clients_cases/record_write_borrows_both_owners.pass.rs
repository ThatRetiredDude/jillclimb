//@ check-pass
use willclimb::Value;
use willclimb_task::{Error, Host, MutableCells, Records, Task};
pub fn write<'h, H: Host, R: MutableCells>(
    task: &mut Task<'h, H>, other: &mut Task<'h, H>,
    rows: &mut Records<H, R>, peer: &mut Records<H, R>,
) -> Result<(), Error> {
    let permit = rows.edit(task, 0, 0..1)?;
    permit.fill_with(|_| Ok(Value::I32(1)))?;
    core::mem::swap(task, other);
    core::mem::swap(rows, peer);
    Ok(())
}
