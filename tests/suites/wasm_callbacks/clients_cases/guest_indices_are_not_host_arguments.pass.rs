//@ check-pass
use willclimb::{CallEntry, Host, HostValue, Store, Value};
pub fn send<H: Host>(s: &mut Store<'_, H>, f: CallEntry, v: HostValue, raw: Value) {
    drop(s.invoke(f, &[v]));
}
