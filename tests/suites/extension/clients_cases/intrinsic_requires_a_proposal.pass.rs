//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, RealmIntrinsic};
fn intrinsic<H: ExtensionHost>(call: HostCall<'_, H>) -> Option<HostResult<'_,H>> {
    call.function_intrinsic(0, RealmIntrinsic::Proxy)
}
