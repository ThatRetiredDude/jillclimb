//@ check-pass
use jillclimb_json_work::{Guard, JsonHost};
pub fn park<H: JsonHost>(guard: Guard<'_, H>) {
    let _ = guard.suspend();
}
