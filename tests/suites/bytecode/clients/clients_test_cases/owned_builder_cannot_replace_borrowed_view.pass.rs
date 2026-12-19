//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost};
pub fn edit<'a, H: CodeHost<BytecodeBuffer = &'static mut [u8]>>(
    slot: &mut Builder<H, &'a mut [u8]>, owned: Builder<H>,
) {
    let _ = (slot.current(), owned.current());
}
