//@ check-fail
//@ diagnostic-span: 19..38
use jillclimb_bytecode::{Builder, CodeHost};
use jillclimb_policy::Reservation;
pub fn finish<H: CodeHost>(host: &H, charge: &mut Reservation<'_>, b: Builder<H>) {
    drop(b.finish(host, &mut **charge));
    //~^ ERROR E0308
}
