//@ check-pass
use jillclimb_policy::OwnedBudget;
pub fn run(owner: &mut OwnedBudget, other: &mut OwnedBudget) {
    let (_, permission) = owner.authorize_setup();
    let _ = other;
    drop(permission);
}
