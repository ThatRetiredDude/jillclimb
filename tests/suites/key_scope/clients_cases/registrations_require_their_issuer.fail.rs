//@ check-fail
//@ diagnostic-span: 5..24
use climb_identity::{CompactStamp, Issuer, Registration};
pub fn current(id: Registration, issuer: &'static Issuer, saved: CompactStamp) -> bool {
    id.stamp() == saved
    //~^ ERROR E0369
}
