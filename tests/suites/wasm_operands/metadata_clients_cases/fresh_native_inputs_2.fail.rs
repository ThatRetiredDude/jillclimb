//@ check-fail
//@ diagnostic-span: 13..52
use jillclimb_extension_snapshot::NativeInputs;
pub fn read(batch: NativeInputs<'_>) {
    let _ = batch.finish(); let _ = batch.finish();
    //~^ ERROR E0382
}
