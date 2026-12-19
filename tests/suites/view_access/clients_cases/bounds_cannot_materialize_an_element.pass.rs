//@ check-pass
pub fn query(bounds: jillclimb_view_access::Indexed,
index: jillclimb_typed_index::Index) {
    let _ = bounds.attributes(index);
}
