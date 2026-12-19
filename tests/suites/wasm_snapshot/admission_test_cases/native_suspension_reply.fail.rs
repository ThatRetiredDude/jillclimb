//@ check-fail
//@ diagnostic-span: 13..53
use willclimb::{Host, Store, Suspension};

pub fn select<H: Host>(store: &mut Store<'_, H>, ticket: &Suspension) {
    let _ = willclimb_engine::bridge_reply(store, 0);
    //~^ ERROR E0425
    let _ = store.abandon(ticket);
}
