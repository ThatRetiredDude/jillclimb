//@ check-pass
use jillclimb_module_state::{Active, Completion, ModuleStateHost, Released};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn start<H: ModuleStateHost>(
    host: &H, budget: &mut Budget, top: ObjectId, ready: Released<'_, H>,
    _pending: Active<'_, H>, _complete: Completion<'_, H>,
) {
    let _ = ready.running(host, budget, top);
}
