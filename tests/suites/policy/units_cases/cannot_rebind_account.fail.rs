//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_policy::{Account, Budget};
pub fn payer(account: Account, budget: &mut Budget) {
    budget.account = Some(account);
    //~^ ERROR E0616
}
