//@ check-fail
//@ diagnostic-span: 11..29
use jillclimb_regexp::{Flags, Node, NameId, StringId};
pub fn reference(id: NameId, text: StringId) -> Node {
    Node::NamedBackref(text, Flags::default())
    //~^ ERROR E0308
}
