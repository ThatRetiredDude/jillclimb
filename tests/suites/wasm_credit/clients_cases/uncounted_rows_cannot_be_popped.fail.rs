//@ check-fail
//@ diagnostic-span: 13..23
use willclimb_task::{Host, List};
pub fn remove<H: Host, T: Copy + Send + Sync>(list: &mut List<H, T>) {
    let _ = list.pop();
    //~^ ERROR E0599
}
