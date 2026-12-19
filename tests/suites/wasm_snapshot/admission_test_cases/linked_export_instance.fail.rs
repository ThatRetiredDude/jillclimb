//@ check-fail
//@ diagnostic-span: 5..53
use willclimb::{Host, Store, Instance, Error};
use willclimb_engine::BridgeExports;
pub async fn read<H: Host>(store: &mut Store<'_, H>, first: Instance, other: Instance) -> Result<(), Error> {
    let mut exports = BridgeExports::new(store, first, 0)?;
    exports.instance = other; exports.read(store, 0).await?;
    //~^ ERROR E0616
    Ok(())
}
