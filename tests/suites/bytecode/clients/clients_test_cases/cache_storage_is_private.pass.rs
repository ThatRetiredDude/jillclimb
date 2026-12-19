//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost};
pub fn write<H: CodeHost>(b: &mut Builder<H, &mut [u8]>) {
    let _ = b.current();
}
