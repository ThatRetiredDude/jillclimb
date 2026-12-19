//@ check-fail
//@ diagnostic-span: 17..32
use willclimb_task::{Host, Operands, Task};
pub fn inspect<H: Host>(stack: &mut Operands<H>, task: &mut Task<'_, H>) {
    let _ = stack.get(task, 0);
    let _ = stack.pop(task);
    if let Ok(mut inputs) = stack.inputs(task) {
        let _ = stack.pop(task);
        //~^ ERROR E0499
        let _ = inputs.take();
    }
}
