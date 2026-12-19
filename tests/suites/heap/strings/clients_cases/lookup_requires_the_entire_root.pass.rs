//@ check-pass
use jillclimb_string_index::{Index, Root, Roots, SearchRow};
pub fn lookup(root: Roots, _last: Root) {
    let _ = Index::find_iter(&[65u16].into_iter(), root, |_| SearchRow::Missing, |_| Ok(()));
}
