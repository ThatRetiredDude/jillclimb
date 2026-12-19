//@ check-fail
//@ diagnostic-span: 52..67
use jillclimb_string_index::{Index, Root, Roots, SearchRow};
pub fn lookup(root: Roots, _last: Root) {
    let _ = Index::find_iter(&[65u16].into_iter(), _last.id(), |_| SearchRow::Missing, |_| Ok(()));
    //~^ ERROR E0308
}
