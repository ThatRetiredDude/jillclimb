//@ check-pass
use willclimb_task::{Host, List, Task};
pub async fn grow<H: Host>(list: &mut List<H, u8>, task: &mut Task<'_, H>) {
    let _ = list.push(task, 0).await;
}
