//@ check-pass
use jillclimb_policy::{Budget, Host};
pub fn example<H: Host>(host: &H, budget: &mut Budget) {
    let Ok(refund) = budget.memory_refund(0) else { return };
    let Ok(retired) = refund.discard_frame() else { return };
    // before finish
    let _ = retired.finish::<H::Error>(host);
}
