//@ check-fail
//@ diagnostic-span: 34..45
use willclimb::Value;
use willclimb_task::{Error, Host, MutableCells, Records};
pub fn write<H: Host, R: MutableCells>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<(), Error> {
    records.edit(task, 0, 0..1)?.copy(1..2)?;
    //~^ ERROR E0061
    Ok(())
}
