//@ check-fail
//@ diagnostic-span: 5..17
use willclimb_task::{Block, Error, Host, Task};
pub fn view<'a, H: Host>(block: &'a Block<H, u8>, payer: &'a Task<'_, H>, _other: &Task<'a, H>) -> Result<&'a [u8], Error> {
    block.read()
    //~^ ERROR E0061
}
