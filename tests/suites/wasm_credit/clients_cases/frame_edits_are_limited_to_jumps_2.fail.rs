//@ check-fail
//@ diagnostic-span: 13..97
use willclimb_task::{Frame, Frames, Host, Task};
pub fn jump<H: Host>(frames: &mut Frames<H>, task: &mut Task<'_, H>, expected: Frame, pc: usize) {
    let _ = {let c = frames.cursor(task, expected).unwrap(); let _ = task.charge(1); c.jump(pc)};
    //~^ ERROR E0499
}
