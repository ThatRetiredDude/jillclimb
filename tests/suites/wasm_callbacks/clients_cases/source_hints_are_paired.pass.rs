//@ check-pass
use willclimb::{Error, Host, Store};
pub fn count<H: Host>(store: &Store<'_, H>) -> Result<usize, Error> {
    Ok(store.sources()?.len())
}
