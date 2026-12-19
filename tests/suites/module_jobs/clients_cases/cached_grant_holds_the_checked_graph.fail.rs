//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_module_graph::ModuleLoader;
use jillclimb_module_state::{Dispatch, ModuleStateHost, Modules, Pending};
use jillclimb_policy::Budget;
use jillclimb_programs::{ProgramHost, Programs};
pub async fn cached<H: ProgramHost + ModuleStateHost + jillclimb_jobs::JobHost + jillclimb_heap::HeapHost + jillclimb_import_permission::ImportAttributes, L: ModuleLoader<Error = H::Error>>(
    host: &H, budget: &mut Budget, programs: &Programs<H>, modules: &mut Modules<H>,
    loader: &L, heap: &jillclimb_heap::Heap<H>, root: Pending<'_, H>,
) {
    let Ok(edges) = modules.retained_edges(programs, budget) else { return };
    let Ok(Dispatch::Cached(hit)) =
        edges.authorize::<&[u8], L>(host, budget, &[], loader, heap, root).await else { return };
    *modules = Modules::new(); drop(hit);
    //~^ ERROR E0506
    *modules = Modules::new();
}
