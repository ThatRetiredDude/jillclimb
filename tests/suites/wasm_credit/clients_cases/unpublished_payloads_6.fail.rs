//@ check-fail
//@ diagnostic-span: 13..29
use willclimb_task::{Host, Published, Task, WrapperRow, Wrappers};
pub fn add<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let _ = rows.truncate(0);
    //~^ ERROR E0599
    let _: Result<&[Published<WrapperRow>], _> = rows.read(task);
}
