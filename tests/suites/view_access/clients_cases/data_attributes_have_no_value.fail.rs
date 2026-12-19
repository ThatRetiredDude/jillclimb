//@ check-fail
//@ diagnostic-span: 34..49
use jillclimb_property::{Attributes, AttributeKind};
pub fn query(attrs: Attributes) {
    if let AttributeKind::Data { writable, value } = attrs.kind {
    //~^ ERROR E0026
        let _ = writable;
    }
}
