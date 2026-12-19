//@ check-pass
use willclimb_task::{Host, Registry};
pub fn access<H: Host>(rows: &mut Registry<H, u8>) {
    let _ = rows.get(0);
}
