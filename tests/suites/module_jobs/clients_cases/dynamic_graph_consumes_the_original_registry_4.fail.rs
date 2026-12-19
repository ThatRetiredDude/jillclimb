//@ check-fail
//@ diagnostic-span: 5..48
use jillclimb_module_graph::{FreshRoot, GrantedRoot, Graph, ModuleKey};
pub fn graph<'a, H, B, L>(grant: FreshRoot<'a, B, L>, unchecked: GrantedRoot<'a, '_, H, B, L>, _key: ModuleKey) -> Graph<'a, B, L> {
    let _ = grant.sources; Graph::Import(grant)
    //~^ ERROR E0616
}
