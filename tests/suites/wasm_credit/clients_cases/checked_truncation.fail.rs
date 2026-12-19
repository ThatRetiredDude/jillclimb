//@ check-fail
//@ diagnostic-span: 5..21
use willclimb_task::{Error, Host, List, Task};
pub fn discard<H: Host>(rows: &mut List<H, u8>, task: &Task<'_, H>) -> Result<(), Error> {
    rows.truncate(0)
    //~^ ERROR E0061
}
