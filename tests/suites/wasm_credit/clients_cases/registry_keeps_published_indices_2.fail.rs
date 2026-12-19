//@ check-fail
//@ diagnostic-span: 13..29
use willclimb_task::{Host, Registry};
pub fn access<H: Host>(rows: &mut Registry<H, u8>) {
    let _ = rows.truncate(0);
    //~^ ERROR E0599
}
