//@ check-fail
//@ diagnostic-span: 5..101
use willclimb::{Binding, Host, ImportResolution, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> ImportResolution<'a> {
    let mut grant = store.grant_host(1)?.unwrap(); grant.binding = Binding::Host(0); Some(Ok(grant))
    //~^ ERROR E0616
}
