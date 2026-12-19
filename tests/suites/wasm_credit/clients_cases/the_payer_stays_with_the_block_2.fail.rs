//@ check-fail
//@ diagnostic-span: 13..26
use willclimb_task::{Block, Host};
pub fn inspect<H: Host>(block: Block<H, u8>, task: &mut willclimb_task::Task<'_, H>) {
    let mut block = block.publish(0_usize);
    let _ = block.write();
    //~^ ERROR E0061
    let _ = block.count();
}
