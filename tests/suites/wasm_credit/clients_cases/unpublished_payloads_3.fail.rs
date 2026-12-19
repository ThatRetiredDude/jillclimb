//@ check-fail
//@ diagnostic-span: 50..69
use willclimb_task::{Host, Published, Task, WrapperRow, Wrappers};
pub fn add<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let _ = rows.insert_wrapper(task, item);
    let _: Result<&[Published<WrapperRow>], _> = rows.entries.read();
    //~^ ERROR E0616
}
