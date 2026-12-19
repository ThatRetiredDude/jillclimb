//@ check-pass
use jillclimb_environment::{EnvironmentSlot, ScopeBuffer};

fn admit<B: ScopeBuffer>(_: B) {}
fn client(slots: &mut [EnvironmentSlot]) {
    admit(slots);
}
