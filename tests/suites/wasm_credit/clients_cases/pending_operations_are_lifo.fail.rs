//@ check-fail
//@ diagnostic-span: 13..27
use willclimb_task::{Host, PendingStack};
pub fn access<H: Host>(pending: &mut PendingStack<H, u8>) {
    let _ = pending.get(0);
    //~^ ERROR E0599
}
