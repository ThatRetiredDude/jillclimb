//@ check-fail
//@ diagnostic-span: 10..75
use willclimb::{Host, SnapshotReader, StoreImport};
pub fn load<H: Host, R: SnapshotReader>(i: StoreImport<'_, H>, r: &mut R) {
    drop(i.finish(&[], r, |_, _, _, _| None, willclimb::Policy::default()));
    //~^ ERROR E0061
}
