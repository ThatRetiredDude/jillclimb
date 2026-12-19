//@ check-pass
use willclimb::{DirectReply, HostValue, Results, Value};
pub fn direct(r: Results<'_>, v: HostValue, raw: Value) -> DirectReply<'_> {
    r.write([v])
}
