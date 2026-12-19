//@ check-pass
use jillclimb_policy::{Budget, OwnedBudget};
pub fn run(owner: &mut OwnedBudget, _guest: &mut Budget) {
    owner.start_execution();
    drop(owner.host_setup());
    let _ = owner.authorize_setup();
}
