//@ check-pass
use climb_identity::{Identity, Issuer, Stamp};
pub fn current(id: Identity, issuer: &'static Issuer, saved: Stamp) -> bool {
    id.matches(issuer, saved)
}
