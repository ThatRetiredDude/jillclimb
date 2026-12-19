//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_policy::{Budget, OwnedBudget};
pub fn run(owner: &mut OwnedBudget, _guest: &mut Budget) {
    _guest.start_execution();
    //~^ ERROR E0599
    drop(owner.host_setup());
    let _ = owner.authorize_setup();
}
