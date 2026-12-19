//@ check-fail
//@ diagnostic-span: 13..28
use willclimb_task::{Host, Registry};
pub fn access<H: Host>(rows: &mut Registry<H, u8>) {
    let _ = rows.rows.pop();
    //~^ ERROR E0616
}
