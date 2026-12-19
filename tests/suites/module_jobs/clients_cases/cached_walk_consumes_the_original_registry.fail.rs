//@ check-fail
//@ diagnostic-span: 13..78
use jillclimb_module_graph::{GrantedRoot, ModuleKey, ModuleLoader};
use jillclimb_module_state::{ModuleStateHost, Modules, Pending};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};

pub async fn cached<H: ProgramHost + ModuleStateHost + jillclimb_jobs::JobHost, B: AsRef<[u8]> + Sync, L: ModuleLoader<Error = H::Error>>(
    host: &H, budget: &mut Budget, grant: GrantedRoot<'_, '_, H, B, L>, _key: ModuleKey,
    programs: &Programs<H>, modules: &Modules<H>, root: Pending<'_, H>,
) {
    let Ok(edges) = modules.retained_edges(programs, budget) else { return };
    let _ = GrantedRoot::lookup(grant, &edges, CodeId(0), root.import().name).await;
    //~^ ERROR E0061
}
