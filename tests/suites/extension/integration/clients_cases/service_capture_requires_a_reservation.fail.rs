//@ check-fail
//@ diagnostic-span: 36..54
use jillclimb::{ExtensionOwner, Realm, Runtime, ServiceRoot, SnapshotWriter};
pub fn capture<H:Runtime,W:SnapshotWriter>(r:&Realm<'_,H>, w:&mut W, owner:ExtensionOwner, root:ServiceRoot) {
    let _ = r.snapshot_for_peer(w, owner, root.key());
    //~^ ERROR E0308
}
