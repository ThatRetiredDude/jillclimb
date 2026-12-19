//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_policy::OwnedBudget;
pub fn run(owner: &mut OwnedBudget, other: &mut OwnedBudget) {
    let (_, permission) = owner.authorize_setup();
    core::mem::swap(owner, other);
    //~^ ERROR E0499
    drop(permission);
}
