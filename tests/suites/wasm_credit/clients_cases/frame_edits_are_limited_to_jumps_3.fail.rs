//@ check-fail
//@ diagnostic-span: 13..93
use willclimb_task::{Frame, Frames, Host, Task};
pub fn jump<H: Host>(frames: &mut Frames<H>, task: &mut Task<'_, H>, expected: Frame, pc: usize) {
    let _ = {let c = frames.cursor(task, expected).unwrap(); let _ = c.jump(pc); c.jump(pc)};
    //~^ ERROR E0382
}
