//@ check-fail
//@ diagnostic-span: 5..74
use jillclimb_gc::Gc;
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::Budget;
use jillclimb_programs::{ProgramHost, Programs};
fn relocate<H: ModuleStateHost + ProgramHost>(
    modules: &mut Modules<H>, programs: &mut Programs<H>,
    gc: &mut Gc<'_>, budget: &mut Budget,
) {
    let trace = modules.gc_roots(programs, gc, budget).unwrap();
    let _ = trace.sources();
    let _ = trace.compact(gc, budget); let _ = trace.compact(gc, budget);
    //~^ ERROR E0382
}
