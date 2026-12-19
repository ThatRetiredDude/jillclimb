//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost};
use jillclimb_policy::Reservation;
pub fn finish<H: CodeHost>(host: &H, charge: &mut Reservation<'_>, b: Builder<H>) {
    drop(b.finish(host, charge));
}
