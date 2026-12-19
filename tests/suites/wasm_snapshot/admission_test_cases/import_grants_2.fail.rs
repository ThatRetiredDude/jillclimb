//@ check-fail
//@ diagnostic-span: 5..47
use willclimb::{Binding, Host, ImportGrant, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> Option<ImportGrant<'a>> {
    willclimb::bridge_binding(store, _binding)
    //~^ ERROR E0425
}
