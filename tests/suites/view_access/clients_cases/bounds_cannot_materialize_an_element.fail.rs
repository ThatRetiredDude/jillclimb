//@ check-fail
//@ diagnostic-span: 13..27
pub fn query(bounds: jillclimb_view_access::Indexed,
index: jillclimb_typed_index::Index) {
    let _ = bounds.buffers;
    //~^ ERROR E0609
}
