//@ check-pass
use jillclimb_extension_snapshot::NativeInputs;
pub fn read(batch: NativeInputs<'_>) {
    let _ = batch.finish();
}
