//@ check-fail
//@ diagnostic-span: 13..25
use willclimb_task::{Host, Registry};
pub fn access<H: Host>(rows: &mut Registry<H, u8>) {
    let _ = rows.edit(0);
    //~^ ERROR E0599
}
