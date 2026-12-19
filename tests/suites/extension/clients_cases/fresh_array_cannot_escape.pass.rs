//@ check-pass
use jillclimb_extension::{ExtensionHost, NativeCall, OutputArray};
async fn emit<'a, H: ExtensionHost>(mut call: NativeCall<'a, H>) {
    let _: OutputArray<'a> = call.array().await.unwrap();
}
