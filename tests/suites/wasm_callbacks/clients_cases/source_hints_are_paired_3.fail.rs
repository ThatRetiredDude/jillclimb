//@ check-fail
//@ diagnostic-span: 8..42
use willclimb::{Error, Host, Store};
pub fn count<H: Host>(store: &Store<'_, H>) -> Result<usize, Error> {
    Ok(store.registry()?.ordered()?.len())
    //~^ ERROR E0624
}
