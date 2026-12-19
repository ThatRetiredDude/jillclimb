//@ check-fail
//@ diagnostic-span: 10..27
use jillclimb_policy::{Budget, OwnedBudget};
pub fn run(owner: &mut OwnedBudget, _guest: &mut Budget) {
    owner.start_execution();
    drop(_guest.host_setup());
    //~^ ERROR E0599
    let _ = owner.authorize_setup();
}
