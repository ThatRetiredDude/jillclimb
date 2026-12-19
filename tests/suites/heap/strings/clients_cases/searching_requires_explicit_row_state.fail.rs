//@ check-fail
//@ diagnostic-span: 62..66
use jillclimb_string_index::{Index, Roots, SearchRow};
pub fn lookup(root: Roots) {
    let _ = Index::find_iter(&[65u16].into_iter(), root, |_| None, |_| Ok(()));
    //~^ ERROR E0308
}
