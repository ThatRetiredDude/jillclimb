//@ check-fail
//@ diagnostic-span: 13..25
use willclimb_task::{Host, Operands, Task};
pub fn inspect<H: Host>(stack: &mut Operands<H>, task: &mut Task<'_, H>) {
    let _ = stack.get(task, 0);
    let _ = stack.take();
    //~^ ERROR E0599
    if let Ok(mut inputs) = stack.inputs(task) {
        let _ = task.check();
        let _ = inputs.take();
    }
}
