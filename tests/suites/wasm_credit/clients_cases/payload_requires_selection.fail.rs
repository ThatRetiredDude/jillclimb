//@ check-fail
//@ diagnostic-span: 13..45
use willclimb_task::{Error, Host, RecordHeader, Records, Task};
pub fn check<H: Host, R: RecordHeader>(rows: &Records<H, R>, task: &Task<'_, H>) -> Result<(), Error> {
    let _ = rows.payload(Default::default())?;
    //~^ ERROR E0599
    Ok(())
}
