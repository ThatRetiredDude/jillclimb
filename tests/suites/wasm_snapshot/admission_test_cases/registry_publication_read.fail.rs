//@ check-fail
//@ diagnostic-span: 13..26
use core::future::pending;
use willclimb::{Host, Store};
use willclimb_engine::bridge_publish;

pub fn publish<H: Host>(store: &mut Store<'_, H>, peer: &mut Store<'_, H>) {
    let guard = bridge_publish(store, pending());
    let _ = store.check();
    //~^ ERROR E0502
    drop(bridge_publish(peer, pending()));
    drop(guard);
}
