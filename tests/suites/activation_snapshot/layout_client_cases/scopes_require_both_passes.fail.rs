//@ check-fail
//@ diagnostic-span: 23..38
use jillclimb_bytecode::{Target, VerificationSlot};
use jillclimb_parked_registers::FrameLayout;
pub fn scope<B>(layout: &FrameLayout<'_, B>, rows: &[VerificationSlot],
    pc: Target, depth: u32) -> Option<bool> {
    FrameLayout::<B>::parameters(rows, pc, depth)
    //~^ ERROR E0308
}
