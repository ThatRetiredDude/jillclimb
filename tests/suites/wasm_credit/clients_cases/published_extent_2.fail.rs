//@ check-fail
//@ diagnostic-span: 13..33
use willclimb_task::{Block, Host, Task};
pub async fn write<H: Host>(b: &mut Block<H, u8>, task: &mut Task<'_, H>) {
    let _ = b.buffer.truncate(0);
    //~^ ERROR E0616
}
