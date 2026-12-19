//@ check-fail
//@ diagnostic-span: 13..30
use jillclimb_module_state::{Active, Completion, ModuleStateHost, Released};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn start<H: ModuleStateHost>(
    host: &H, budget: &mut Budget, top: ObjectId, ready: Released<'_, H>,
    _pending: Active<'_, H>, _complete: Completion<'_, H>,
) {
    let _ = _complete.running(host, budget, top);
    //~^ ERROR E0599
}
