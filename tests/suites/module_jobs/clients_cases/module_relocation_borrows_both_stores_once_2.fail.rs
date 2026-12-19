//@ check-fail
//@ diagnostic-span: 5..33
use jillclimb_gc::Gc;
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::Budget;
use jillclimb_programs::{ProgramHost, Programs};
fn relocate<H: ModuleStateHost + ProgramHost>(
    modules: &mut Modules<H>, programs: &mut Programs<H>,
    gc: &mut Gc<'_>, budget: &mut Budget,
) {
    let trace = modules.gc_roots(programs, gc, budget).unwrap();
    *programs = Programs::new();
    //~^ ERROR E0506
    let _ = trace.compact(gc, budget);
}
