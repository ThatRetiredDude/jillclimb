//@ check-fail
//@ diagnostic-span: 12..29
use jillclimb_module_graph::{FreshRoot, GrantedRoot, Graph, ModuleKey};
pub fn graph<'a, H, B, L>(grant: FreshRoot<'a, B, L>, unchecked: GrantedRoot<'a, '_, H, B, L>, _key: ModuleKey) -> Graph<'a, B, L> {
    Graph::Import(unchecked)
    //~^ ERROR E0308
}
