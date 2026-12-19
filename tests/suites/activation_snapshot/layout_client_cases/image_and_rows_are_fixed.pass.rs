//@ check-pass
use jillclimb_bytecode::{Program, VerificationSlot};
use jillclimb_parked_registers::FrameLayout;
pub fn inspect<'a, B>(mut layout: FrameLayout<'a, B>,
    code: &'a Program<B>, rows: &'a [VerificationSlot]) {
    let _ = layout.code();
}
