//@ check-fail
//@ diagnostic-span: 8..33
use willclimb::{Error, Host, Store};
pub fn count<H: Host>(store: &Store<'_, H>) -> Result<usize, Error> {
    Ok(store.catalog_ids().len())
    //~^ ERROR E0599
}
