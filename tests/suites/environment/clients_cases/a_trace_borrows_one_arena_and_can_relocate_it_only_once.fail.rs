//@ check-fail
//@ diagnostic-span: 5..33
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_gc::Gc;
use jillclimb_policy::Budget;

fn client<T: EnvironmentAccess>(
    scopes: &mut Environments<T>,
    gc: &mut Gc<'_>,
    budget: &mut Budget,
) {
    let trace = scopes.gc_roots(gc).unwrap();
    let _ = scopes.gc_roots(gc);
    //~^ ERROR E0499
    let _ = trace.compact(gc, budget);
}
