//@ check-fail
//@ diagnostic-span: 29..44
use jillclimb_string_index::{Index, Root, Roots, Vacancy};
pub fn place(roots: &mut Roots, root: Root, vacancy: Vacancy, _existing: Index) {
    let _ = roots.bind(root.id(), _existing, 1, 1);
    //~^ ERROR E0308
}
