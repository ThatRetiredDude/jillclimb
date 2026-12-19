//@ check-fail
//@ diagnostic-span: 42..57
use jillclimb_module_graph::DependencyEdges;
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, Load};
pub fn visit<H: jillclimb_programs::ProgramHost>(host: &H, budget: &mut Budget, edges: &impl DependencyEdges<H>, root: &Load, _script: CodeId) {
    let _ = edges.has_dependencies(host, budget, _script);
    //~^ ERROR E0308
}
