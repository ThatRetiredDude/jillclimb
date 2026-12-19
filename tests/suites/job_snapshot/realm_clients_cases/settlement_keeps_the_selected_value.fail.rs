//@ check-fail
//@ diagnostic-span: 5..24
use jillclimb_jobs::{JobHost, Settlement, SettlementPlan};
pub fn inspect<H: JobHost>(plan: &mut SettlementPlan<'_, H>, other: Settlement) {
    let _ = other;
    plan.result = other;
    //~^ ERROR E0616
}
