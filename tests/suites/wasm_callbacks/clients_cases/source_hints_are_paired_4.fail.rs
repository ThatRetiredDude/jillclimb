//@ check-fail
//@ diagnostic-span: 8..82
use willclimb::{Error, Host, Store};
pub fn count<H: Host>(store: &mut Store<'_, H>) -> Result<usize, Error> {
    Ok({ let rows = store.sources()?; let _charge = store.charge(0); rows.len() })
    //~^ ERROR E0502
}
