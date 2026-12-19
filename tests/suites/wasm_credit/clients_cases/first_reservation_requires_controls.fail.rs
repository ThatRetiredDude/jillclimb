//@ check-fail
//@ diagnostic-span: 5..28
use willclimb_task::{Frames, Host, Operands, Task};
pub fn inherit<H: Host>(slots: &mut Operands<H>, rows: &Frames<H>, _task: &Task<'_, H>) {
    slots.bind_empty(_task);
    //~^ ERROR E0308
}
