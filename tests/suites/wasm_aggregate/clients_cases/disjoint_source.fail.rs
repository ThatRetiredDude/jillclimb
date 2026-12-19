//@ check-fail
//@ diagnostic-span: 5..26
use willclimb_task::{Block, Error, Host, Task};
pub fn view<'a, H: Host>(b: &'a mut Block<H, u8>, t: &'a mut Task<'_, H>) -> Result<&'a mut [u8], Error> {
    b.source(&t.blocks())
    //~^ ERROR E0308
}
