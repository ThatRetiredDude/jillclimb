//@ check-fail
//@ diagnostic-span: 5..24
use climb_identity::{Identity, Issuer, Stamp};
pub fn current(id: Identity, issuer: &'static Issuer, saved: Stamp) -> bool {
    id.stamp() == saved
    //~^ ERROR E0369
}
