//@ check-pass
use willclimb_task::{Frame, Frames, Host, StackRows, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>, frames: &mut Frames<H>,
    _raw: &mut StackRows<H, Frame, true>, f: Frame) {
    let _ = frames.push(task, f);
}
