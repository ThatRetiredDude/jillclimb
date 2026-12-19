//@ check-pass
use jillclimb_buffers::MemoryId;
use jillclimb_extension::{ExtensionHost, NativeCall, PendingMirror};

pub async fn link<'outer: 'inner, 'inner, H: ExtensionHost>(
    mut call: NativeCall<'inner, H>,
    outer: PendingMirror<'outer>,
    owner: MemoryId,
) {
    let inner = call.prepare_mirror(1).await.unwrap();
    let _ = (&outer, &inner);
    let _ = call.alias_mirror(None, inner, owner).await;
}
