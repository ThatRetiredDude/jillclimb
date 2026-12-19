//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost};
use jillclimb_policy::Budget;
pub fn write<H: CodeHost>(host: &H, budget: &mut Budget, b: Builder<H, &mut [u8]>) {
    let _ = (host, budget, b.current());
}
