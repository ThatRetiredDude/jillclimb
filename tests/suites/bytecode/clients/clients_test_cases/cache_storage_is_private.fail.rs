//@ check-fail
//@ diagnostic-span: 13..34
use jillclimb_bytecode::{Builder, CodeHost};
pub fn write<H: CodeHost>(b: &mut Builder<H, &mut [u8]>) {
    let _ = b.buffer.as_mut_ptr();
    //~^ ERROR E0616
}
