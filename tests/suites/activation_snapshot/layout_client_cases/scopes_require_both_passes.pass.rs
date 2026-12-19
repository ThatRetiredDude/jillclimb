//@ check-pass
use jillclimb_bytecode::{Target, VerificationSlot};
use jillclimb_parked_registers::FrameLayout;
pub fn scope<B>(layout: &FrameLayout<'_, B>, rows: &[VerificationSlot],
    pc: Target, depth: u32) -> Option<bool> {
    FrameLayout::<B>::parameters(layout, pc, depth)
}
