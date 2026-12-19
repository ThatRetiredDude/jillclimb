//@ check-fail
//@ diagnostic-span: 5..23
use jillclimb_bytecode::{Program, VerificationSlot};
use jillclimb_parked_registers::FrameLayout;
pub fn inspect<'a, B>(mut layout: FrameLayout<'a, B>,
    code: &'a Program<B>, rows: &'a [VerificationSlot]) {
    layout.rows = rows;
    //~^ ERROR E0616
}
