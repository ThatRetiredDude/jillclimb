//@ check-fail
//@ diagnostic-span: 13..106
use willclimb_task::{Host, Published, Task, WrapperRow, Wrappers};
pub fn add<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let _ = willclimb_task::List::<H, Published<WrapperRow>>::new(task.host()).insert_wrapper(task, item);
    //~^ ERROR E0599
    let _: Result<&[Published<WrapperRow>], _> = rows.read(task);
}
