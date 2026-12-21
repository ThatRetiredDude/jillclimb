//@ check-pass
use climb_identity::{CompactStamp, Issuer, Registration};
pub fn current(id: Registration, issuer: &'static Issuer, saved: CompactStamp) -> bool {
    id.matches(issuer, saved)
}
