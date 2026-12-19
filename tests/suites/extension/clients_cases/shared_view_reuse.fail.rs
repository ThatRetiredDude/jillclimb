//@ check-fail
//@ diagnostic-span: 42..47
use jillclimb_buffers::MemoryId;
use jillclimb_extension::{ExtensionHost, NativeCall};

pub async fn bind<'a, H: ExtensionHost>(mut call: NativeCall<'a, H>, owner: MemoryId) {
    let first = call.prepare_mirror(1).await.unwrap();
    let old = call.alias_mirror(None, first, owner).await.unwrap();
    let next = call.prepare_mirror(2).await.unwrap();
    let _ = call.alias_mirror(Some(old), first, owner).await;
    //~^ ERROR E0382
}
