//@ check-pass
use jillclimb_jobs::{JobHost, Settlement, SettlementPlan};
pub fn inspect<H: JobHost>(plan: &mut SettlementPlan<'_, H>, other: Settlement) {
    let _ = other;
    let _ = plan.value();
}
