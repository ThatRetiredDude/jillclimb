//@ check-fail
//@ diagnostic-span: 5..33
use willclimb_task::{Host, List, Task};
pub async fn grow<H: Host>(list: &mut List<H, u8>, task: &mut Task<'_, H>) {
    task.account = None; let _ = list.push(task, 0).await;
    //~^ ERROR E0616
}
