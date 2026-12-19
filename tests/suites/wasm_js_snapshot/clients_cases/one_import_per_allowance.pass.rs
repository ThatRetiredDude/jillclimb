//@ check-pass
use willclimb::{Host, SnapshotReader, StoreImport};
pub fn load<H: Host, R: SnapshotReader>(i: StoreImport<'_, H>, r: &mut R) {
    drop(i.finish(&[], r, |_, _, _, _| None));
}
