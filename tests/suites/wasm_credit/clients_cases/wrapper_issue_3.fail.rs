//@ check-fail
//@ diagnostic-span: 18..49
use willclimb_task::{Host, Task, Wrappers};
pub fn abort<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let issue = rows.issue_wrapper(task, item).unwrap();
    let _ = issue.id();
    let _ = rows.abort_wrapper(task, issue.id());
    //~^ ERROR E0308
}
