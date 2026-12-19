//@ check-fail
//@ diagnostic-span: 13..35
use jillclimb_policy::{Budget, OwnedBudget};
pub fn run(owner: &mut OwnedBudget, _guest: &mut Budget) {
    owner.start_execution();
    drop(owner.host_setup());
    let _ = _guest.authorize_setup();
    //~^ ERROR E0599
}
