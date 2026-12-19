//@ check-fail
//@ diagnostic-span: 5..83
use jillclimb_extension::{ExtensionHost, NativeCall, OutputArray};
async fn emit<'a, H: ExtensionHost>(mut call: NativeCall<'a, H>) {
    fn remember(_: OutputArray<'static>) {} remember(call.array().await.unwrap());
    //~^ ERROR E0521
}
