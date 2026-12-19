//@ check-pass
use jillclimb_cursor::{FrameReturn, GeneratorCaller};

fn park(caller: GeneratorCaller) -> FrameReturn {
    FrameReturn::SuspendedGenerator(caller.owner)
}
