//@ check-fail
//@ diagnostic-span: 12..41
use jillclimb_extension::{ExtensionHost, NativeCall, OutputError};
use jillclimb_value::ObjectId;
async fn fill<H: ExtensionHost>(mut call: NativeCall<'_, H>, id: ObjectId) {
    let bytes = call.indexed_buffer(id, 1, |_| Err(17u32)).await;
    let _: Result<ObjectId, u32> = bytes;
    //~^ ERROR E0308
}
