//@ check-pass
use jillclimb_json_output::{Frame, Key, Member};
pub fn current(frame: &Frame, key: Key) -> Option<Member> {
    frame.property(key)
}
