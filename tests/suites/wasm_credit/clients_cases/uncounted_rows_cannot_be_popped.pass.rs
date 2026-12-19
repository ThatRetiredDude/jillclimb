//@ check-pass
use willclimb_task::{Host, List};
pub fn remove<H: Host, T: Copy + Send + Sync>(list: &mut List<H, T>) {
    let _ = list.count();
}
