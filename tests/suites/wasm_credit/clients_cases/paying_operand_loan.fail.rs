//@ check-fail
//@ diagnostic-span: 9..69
use willclimb_task::{Host, Operands, Task, Values, Error};
pub fn inspect<'a, H: Host>(
    stack: &'a Operands<H>,
    task: &'a Task<'_, H>,
    _peer: &Task<'a, H>,
) {
    let _read = |store| -> Result<Values<'a>, Error> {
        Ok(willclimb_task::values(store, stack.read_from(task, 0)?))
        //~^ ERROR E0603
    };
}
