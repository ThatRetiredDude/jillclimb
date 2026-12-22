//@ check-fail
//@ diagnostic-span: 5..47
use willclimb::{Binding, Host, ImportResolution, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> ImportResolution<'a> {
    willclimb::bridge_binding(store, _binding)
    //~^ ERROR E0425
}
