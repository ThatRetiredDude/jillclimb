//@ check-fail
//@ diagnostic-span: 5..23
use willclimb::{Binding, Host, ImportResolution, Store};
pub fn grant<'a, H: Host>(store: &'a Store<'_, H>, _binding: Binding) -> ImportResolution<'a> {
    Some(Ok(_binding))
    //~^ ERROR E0308
}
