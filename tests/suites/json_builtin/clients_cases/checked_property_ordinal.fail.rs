//@ check-fail
//@ diagnostic-span: 5..49
use jillclimb_json_output::{Frame, Key, Member};
pub fn current(frame: &Frame, key: Key) -> Option<Member> {
    Some(Member::Property(frame.object, key, 0))
    //~^ ERROR E0308
}
