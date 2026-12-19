//@ check-pass

use willclimb::{Host, HostException, Store};

pub fn select<H: Host>(s: &Store<'_, H>, ex: HostException) {
    let _ = willclimb_engine::bridge_payload(s, ex);
}
