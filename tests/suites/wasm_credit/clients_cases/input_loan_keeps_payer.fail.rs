//@ check-fail
//@ diagnostic-span: 13..25
use willclimb_task::{Host, Operands, Task};
pub fn inspect<H: Host>(stack: &mut Operands<H>, task: &mut Task<'_, H>) {
    let _ = stack.get(0);
    //~^ ERROR E0061
    let _ = stack.pop(task);
    if let Ok(mut inputs) = stack.inputs(task) {
        let _ = task.check();
        let _ = inputs.take();
    }
}
