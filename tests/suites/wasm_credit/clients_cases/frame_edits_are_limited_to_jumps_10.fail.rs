//@ check-fail
//@ diagnostic-span: 13..37
use willclimb_task::{Frame, Frames, Host, Task};
pub fn jump<H: Host>(frames: &mut Frames<H>, task: &mut Task<'_, H>, expected: Frame, pc: usize) {
    let _ = Frame { pc, ..expected };
    //~^ ERROR E0308
}
