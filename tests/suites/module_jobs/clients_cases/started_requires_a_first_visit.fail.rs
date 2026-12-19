//@ check-fail
//@ diagnostic-span: 9..29
use jillclimb_module_state::{ModuleStateHost, Modules, Outcome};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};
pub fn start<H: ModuleStateHost + ProgramHost>(
    host: &H, modules: &mut Modules<H>, _other: &mut Modules<H>, budget: &mut Budget,
    programs: &mut Programs<H>, code: CodeId,
) {
    if let Ok(Some(visit)) = modules.begin(host, budget, code, code, false) {
        let _ = code.started(host, budget, programs, Outcome::Done);
        //~^ ERROR E0599
    }
}
