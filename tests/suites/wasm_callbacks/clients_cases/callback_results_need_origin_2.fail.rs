//@ check-fail
//@ diagnostic-span: 22..28
use willclimb::{Host, HostValue, Reply, Value};
pub fn answer<H: Host>(r: Reply<'_, '_, H>, v: HostValue, raw: Value) {
    drop(r.resume(Ok(&[raw])));
    //~^ ERROR E0308
}
