//@ check-pass
use jillclimb_property::{Attributes, AttributeKind};
pub fn query(attrs: Attributes) {
    if let AttributeKind::Data { writable, .. } = attrs.kind {
        let _ = writable;
    }
}
