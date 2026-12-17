//! Compile-time limits on integer-indexed property queries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Computing element attributes needs neither bytes nor an integer store.
#[test]
fn bounds_cannot_materialize_an_element() {
    let client = "pub fn query(bounds: jillclimb_view_access::Indexed,
        index: jillclimb_typed_index::Index) {
            let _ = bounds.attributes(index);
        }";
    check(
        client,
        "bounds.attributes(index)",
        "bounds.buffers",
        "E0609",
    );
    check(
        client,
        "bounds.attributes(index)",
        "bounds.integers",
        "E0609",
    );
}

/// The result of an attributes query carries no data value.
#[test]
fn data_attributes_have_no_value() {
    check(
        "use jillclimb_property::{Attributes, AttributeKind};
         pub fn query(attrs: Attributes) {
             if let AttributeKind::Data { writable, .. } = attrs.kind {
                 let _ = writable;
             }
         }",
        "writable, ..",
        "writable, value",
        "E0026",
    );
}
