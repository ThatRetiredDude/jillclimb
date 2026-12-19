//@ check-pass
use jillclimb_policy::{Account, Budget};
pub fn payer(account: Account, budget: &mut Budget) {
    let _ = account.check::<()>(budget);
}
