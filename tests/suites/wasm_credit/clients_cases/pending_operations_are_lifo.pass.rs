//@ check-pass
use willclimb_task::{Host, PendingStack};
pub fn access<H: Host>(pending: &mut PendingStack<H, u8>) {
    let _ = pending.last();
}
