//@ check-fail
//@ diagnostic-span: 47..87
use jillclimb::{ExtensionHost, NativeCall, ObjectId};
use willclimb::{Host, Store};
use jillclimb_extension_execution::exported_function;
pub async fn lookup<H: Host, J: ExtensionHost>(
    store: &Store<'_, H>, call: &mut NativeCall<'_, J>,
    ctx: ObjectId, address: willclimb::FuncAddr,
) {
    let _ = exported_function(store, call, ctx, willclimb::MemoryAddr(address.0), ctx).await;
    //~^ ERROR E0308
}
