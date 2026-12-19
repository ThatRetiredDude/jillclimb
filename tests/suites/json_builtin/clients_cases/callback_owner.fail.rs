//@ check-fail
//@ diagnostic-span: 13..32
use jillclimb_json_work::{Guard, JsonHost};
pub fn suspend<H: JsonHost>(left: Guard<'_, H>, right: &mut Guard<'_, H>) {
    let _peer = right.split().1;
    let _ = left.suspend(_peer);
    //~^ ERROR E0061
}
