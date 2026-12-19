//@ check-fail
//@ diagnostic-span: 5..63
use jillclimb_environment::{EnvironmentArena, EnvironmentSlot};
use jillclimb_policy::Budget;

fn link(env: &mut EnvironmentArena<Vec<EnvironmentSlot>, ()>, budget: &mut Budget,
        owner: jillclimb_heap::ScopeOwner) {
    let link = env.prepare_module_heap(budget, owner.heap()).unwrap();
    let _ = core::mem::take(env); link.commit(owner).unwrap();
    //~^ ERROR E0499
}
