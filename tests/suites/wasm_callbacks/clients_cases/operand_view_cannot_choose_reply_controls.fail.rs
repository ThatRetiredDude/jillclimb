//@ check-fail
//@ diagnostic-span: 13..49
use willclimb::Host;
use willclimb_stack::Stack;
use willclimb_task::{BranchLabel, Frames, Labels, Operands, Task};
pub async fn replace<H: Host, T: BranchLabel>(
    stack: &mut Stack<H>, task: &mut Task<'_, H>,
    operands: &mut Operands<H>, frames: &mut Frames<H>, labels: &mut Labels<H,T>,
) {
    let _ = &stack;
    let _ = stack.values_mut().replace_arguments(task, 0, 1, (frames, 0), (labels, 0)).await;
    //~^ ERROR E0599
}
