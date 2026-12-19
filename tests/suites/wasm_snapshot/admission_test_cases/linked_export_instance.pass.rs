//@ check-pass
use willclimb::{Host, Store, Instance, Error};
use willclimb_engine::BridgeExports;
pub async fn read<H: Host>(store: &mut Store<'_, H>, first: Instance, other: Instance) -> Result<(), Error> {
    let mut exports = BridgeExports::new(store, first, 0)?;
    exports.read(store, 0).await?;
    Ok(())
}
