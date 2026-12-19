//@ check-fail
//@ diagnostic-span: 15..28
use willclimb::{Host, Store, Suspension};
pub fn cancel<H: Host>(s: &mut Store<'_, H>, call: &Suspension) {
    let _ = s.abandon_to(0);
    //~^ ERROR E0624
}
