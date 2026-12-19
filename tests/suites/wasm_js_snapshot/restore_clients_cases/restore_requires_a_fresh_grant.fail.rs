//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_extension_wasm::{Bridge, Checkpoint, Modules, RestoreCatalog, RestoreModules};
use willclimb::{Limits, Policy, SnapshotError, SnapshotReader};
pub async fn load<H: Modules + RestoreModules>(
    host: &H, saved: &Checkpoint, reader: &mut impl SnapshotReader,
) -> Result<(), SnapshotError> {
    let mut catalog = RestoreCatalog::new(host);
    let bridge = Bridge::restore(&mut catalog, Policy::default(), Limits::default(), saved, reader).await?;
    let _: Bridge<'_, H> = bridge;
    //~^ ERROR E0308
    Ok(())
}
