//@ check-pass
use willclimb_task::{Frame, Frames, Host, Task};
pub fn jump<H: Host>(frames: &mut Frames<H>, task: &mut Task<'_, H>, expected: Frame, pc: usize) {
    let _ = frames.cursor(task, expected).unwrap().jump(pc);
}
