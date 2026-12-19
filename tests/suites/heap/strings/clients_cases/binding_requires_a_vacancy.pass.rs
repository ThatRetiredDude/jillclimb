//@ check-pass
use jillclimb_string_index::{Index, Root, Roots, Vacancy};
pub fn place(roots: &mut Roots, root: Root, vacancy: Vacancy, _existing: Index) {
    let _ = roots.bind(root.id(), vacancy, 1, 1);
}
