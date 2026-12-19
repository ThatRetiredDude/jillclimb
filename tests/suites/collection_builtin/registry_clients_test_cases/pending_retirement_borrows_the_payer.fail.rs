//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_policy::{Budget, Host};
pub fn example<H: Host>(host: &H, budget: &mut Budget) {
    let Ok(refund) = budget.memory_refund(0) else { return };
    let Ok(retired) = refund.discard_frame() else { return };
    let _ = budget.poll(host);
    //~^ ERROR E0499
    let _ = retired.finish::<H::Error>(host);
}
