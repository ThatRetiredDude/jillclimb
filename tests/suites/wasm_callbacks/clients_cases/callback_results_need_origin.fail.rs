//@ check-fail
//@ diagnostic-span: 7..19
use willclimb::{DirectReply, HostValue, Results, Value};
pub fn direct(r: Results<'_>, v: HostValue, raw: Value) -> DirectReply<'_> {
    r.write([raw])
    //~^ ERROR E0271
}
