//@ check-fail
//@ diagnostic-span: 5..19
use jillclimb_environment::{EnvironmentSlot, ScopeBuffer};

fn admit<B: ScopeBuffer>(_: B) {}
fn client(slots: &mut [EnvironmentSlot]) {
    admit(&*slots);
    //~^ ERROR E0277
}
