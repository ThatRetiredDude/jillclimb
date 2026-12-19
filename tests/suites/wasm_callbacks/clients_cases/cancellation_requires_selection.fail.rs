//@ check-fail
//@ diagnostic-span: 15..30
use willclimb::{Host, Store, Suspension};
pub fn cancel<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.abandon(0usize);
    //~^ ERROR E0308
}
