//@ check-fail
//@ diagnostic-span: 13..28
pub fn query(bounds: jillclimb_view_access::Indexed,
index: jillclimb_typed_index::Index) {
    let _ = bounds.integers;
    //~^ ERROR E0609
}
