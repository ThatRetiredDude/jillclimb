//@ check-fail
//@ diagnostic-span: 5..50
use jillclimb_string_index::{Root, Roots, Vacancy};
pub fn place(roots: &mut Roots, root: Root, vacancy: Vacancy) {
    let _ = roots.bind(root.id(), vacancy, 1, 1);
    let _ = roots.bind(root.id(), vacancy, 1, 1);
    //~^ ERROR E0382
}
