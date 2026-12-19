//@ check-fail
//@ diagnostic-span: 5..61
use willclimb::{Host, SnapshotReader, StoreImport};
pub fn load<H: Host, R: SnapshotReader>(i: StoreImport<'_, H>, r: &mut R) {
    drop(i.finish(&[], r, |_, _, _, _| None)); drop(i.finish(&[], r, |_, _, _, _| None));
    //~^ ERROR E0382
}
