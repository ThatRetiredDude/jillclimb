//@ check-pass
use willclimb_task::{Error, Host, List, Task};
pub fn discard<H: Host>(rows: &mut List<H, u8>, task: &Task<'_, H>) -> Result<(), Error> {
    rows.truncate(task, 0)
}
