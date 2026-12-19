//@ check-fail
//@ diagnostic-span: 13..20
use willclimb::Value;
use willclimb_task::{Error, Host, MutableCells, Records};
pub fn write<H: Host, R: MutableCells>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<(), Error> {
    records.edit(0)?.fill_with(|_| Ok(Value::I32(1)))?;
    //~^ ERROR E0061
    Ok(())
}
