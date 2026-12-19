//@ check-pass
use willclimb::{Host, Store, Suspension};
pub fn cancel<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.abandon(call);
}
