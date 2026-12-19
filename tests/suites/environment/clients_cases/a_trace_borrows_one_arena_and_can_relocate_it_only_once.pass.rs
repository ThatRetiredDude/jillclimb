//@ check-pass
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_gc::Gc;
use jillclimb_policy::Budget;

fn client<T: EnvironmentAccess>(
    scopes: &mut Environments<T>,
    gc: &mut Gc<'_>,
    budget: &mut Budget,
) {
    let trace = scopes.gc_roots(gc).unwrap();
    let _ = trace.visit(0, gc);
    let _ = trace.compact(gc, budget);
}
