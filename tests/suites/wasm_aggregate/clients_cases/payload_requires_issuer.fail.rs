//@ check-fail
//@ diagnostic-span: 49..56

use willclimb::{Host, HostException, Store};

pub fn select<H: Host>(s: &Store<'_, H>, ex: HostException) {
    let _ = willclimb_engine::bridge_payload(s, ex.id());
    //~^ ERROR E0308
}
