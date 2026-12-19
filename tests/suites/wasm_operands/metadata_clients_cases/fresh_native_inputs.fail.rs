//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_extension_snapshot::NativeInputs;
pub fn read(batch: NativeInputs<'_>) {
    let _ = batch.values;
    //~^ ERROR E0616
}
