//@ check-fail
//@ diagnostic-span: 13..37
use willclimb_task::{Host, Published, Task, WrapperRow, Wrappers};
pub fn add<H: Host>(rows: &mut Wrappers<H>, item: willclimb::EqRef, task: &mut Task<'_, H>) {
    let _ = WrapperRow::new(0, item);
    //~^ ERROR E0624
    let _: Result<&[Published<WrapperRow>], _> = rows.read(task);
}
