//@ check-pass
use jillclimb_string_index::{Root, Roots, Vacancy};
pub fn place(roots: &mut Roots, root: Root, vacancy: Vacancy) {
    let _ = roots.bind(root.id(), vacancy, 1, 1);
    // retry
}
