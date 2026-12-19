//@ check-pass
use willclimb::{Host, HostValue, Reply, Value};
pub fn answer<H: Host>(r: Reply<'_, '_, H>, v: HostValue, raw: Value) {
    drop(r.resume(Ok(&[v])));
}
