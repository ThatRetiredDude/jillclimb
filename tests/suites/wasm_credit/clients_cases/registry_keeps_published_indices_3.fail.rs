//@ check-fail
//@ diagnostic-span: 13..30
use willclimb_task::{Host, Registry};
pub fn access<H: Host>(rows: &mut Registry<H, u8>) {
    let _ = rows.put_at(0, 1);
    //~^ ERROR E0599
}
