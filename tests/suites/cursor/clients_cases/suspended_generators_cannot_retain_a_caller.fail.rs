//@ check-fail
//@ diagnostic-span: 37..43
use jillclimb_cursor::{FrameReturn, GeneratorCaller};

fn park(caller: GeneratorCaller) -> FrameReturn {
    FrameReturn::SuspendedGenerator(caller)
    //~^ ERROR E0308
}
