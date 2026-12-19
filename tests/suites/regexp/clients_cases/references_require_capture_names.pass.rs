//@ check-pass
use jillclimb_regexp::{Flags, Node, NameId, StringId};
pub fn reference(id: NameId, text: StringId) -> Node {
    Node::NamedBackref(id, Flags::default())
}
