//@ check-fail
//@ diagnostic-span: 5..88
use willclimb::{Binding, Host, ImportGrant, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> Option<ImportGrant<'a>> {
    let mut grant = store.grant_host(1)?; grant.binding = Binding::Host(0); Some(grant)
    //~^ ERROR E0616
}
