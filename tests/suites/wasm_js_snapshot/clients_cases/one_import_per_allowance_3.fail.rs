//@ check-fail
//@ diagnostic-span: 5..35
use willclimb::{Host, SnapshotReader, StoreImport};
pub fn load<H: Host, R: SnapshotReader>(i: StoreImport<'_, H>, r: &mut R) {
    let _ = i.spent; drop(i.finish(&[], r, |_, _, _, _| None));
    //~^ ERROR E0616
}
