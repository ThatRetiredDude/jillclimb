//@ check-pass
use willclimb_task::{Host, Operands, Task, Values, Error};
pub fn inspect<'a, H: Host>(
    stack: &'a Operands<H>,
    task: &'a Task<'_, H>,
    _peer: &Task<'a, H>,
) {
    let _read = |store| -> Result<Values<'a>, Error> {
        stack.host_range(task, store, 0..stack.count())
    };
}
