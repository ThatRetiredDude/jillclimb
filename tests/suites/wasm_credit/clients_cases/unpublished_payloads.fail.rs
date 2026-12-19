//@ check-fail
//@ diagnostic-span: 13..34
use willclimb_task::{Host, Published, Task, WrapperRow, Wrappers};
pub fn add<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let _ = Published(Some(item));
    //~^ ERROR E0423
    let _: Result<&[Published<WrapperRow>], _> = rows.read(task);
}
