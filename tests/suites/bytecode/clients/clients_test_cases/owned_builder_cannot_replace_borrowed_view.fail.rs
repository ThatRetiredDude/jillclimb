//@ check-fail
//@ diagnostic-span: 13..44
use jillclimb_bytecode::{Builder, CodeHost};
pub fn edit<'a, H: CodeHost<BytecodeBuffer = &'static mut [u8]>>(
    slot: &mut Builder<H, &'a mut [u8]>, owned: Builder<H>,
) {
    let _ = core::mem::replace(slot, owned);
    //~^ ERROR E0521
}
