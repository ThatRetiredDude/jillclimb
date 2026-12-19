//@ check-fail
//@ diagnostic-span: 5..44
use willclimb_task::{Error, Host, List, Task};
pub fn discard<H: Host>(rows: &mut List<H, u8>, task: &Task<'_, H>) -> Result<(), Error> {
    let () = rows.truncate(task, 0); Ok(())
    //~^ ERROR E0308
}
