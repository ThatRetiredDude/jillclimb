//@ check-fail
//@ diagnostic-span: 5..74
use jillclimb_extension::{ExtensionHost, NativeCall, OutputError};
use jillclimb_value::ObjectId;
async fn fill<H: ExtensionHost>(mut call: NativeCall<'_, H>, id: ObjectId) {
    let _ = call.write_byte_by_id(id, 0, 42); let _ = call.indexed_buffer(id, 1, |_| Ok::<_, OutputError>(42)).await;
    //~^ ERROR E0624
}
