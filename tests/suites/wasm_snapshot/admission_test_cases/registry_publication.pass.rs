//@ check-pass
use core::future::pending;
use willclimb::{Host, Store};
use willclimb_engine::bridge_publish;

pub fn publish<H: Host>(store: &mut Store<'_, H>, peer: &mut Store<'_, H>) {
    let guard = bridge_publish(store, pending());
    let _ = peer.check();
    drop(bridge_publish(peer, pending()));
    drop(guard);
}
