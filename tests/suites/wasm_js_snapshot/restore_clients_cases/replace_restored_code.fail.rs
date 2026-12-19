//@ check-fail
//@ diagnostic-span: 9..20
use jillclimb_extension_wasm::{Bridge, Checkpoint, Modules, RestoreCatalog, RestoreModules};
use willclimb::{Limits, Policy, SnapshotError, SnapshotReader};

pub async fn replace<H: Modules + RestoreModules>(
    host: &H,
    saved: &Checkpoint,
    reader: &mut impl SnapshotReader,
) -> Result<(), SnapshotError> {
    let mut images = RestoreCatalog::new(host);
    let mut backup = RestoreCatalog::new(host);
    let live = Bridge::restore(
        &mut images,
        Policy::default(),
        Limits::default(),
        saved,
        reader,
    )
    .await?;
    let next = Bridge::restore(
        &mut images,
        //~^ ERROR E0499
        Policy::default(),
        Limits::default(),
        saved,
        reader,
    );
    drop(live);
    drop(next);
    Ok(())
}
