//@ check-fail
//@ diagnostic-span: 13..55
use willclimb::{Host, Store, Suspension};

pub fn select<H: Host>(store: &mut Store<'_, H>, ticket: &Suspension) {
    let _ = store.reply_to(ticket);
    let _ = willclimb_engine::bridge_abandon(store, 0);
    //~^ ERROR E0425
}
