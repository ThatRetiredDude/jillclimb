//@ check-fail
//@ diagnostic-span: 5..75
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, RealmIntrinsic};
fn intrinsic<H: ExtensionHost>(call: HostCall<'_, H>) -> Option<HostResult<'_,H>> {
    Some(HostResult::FunctionIntrinsic(jillclimb_value::ObjectId::new(0)))
    //~^ ERROR E0308
}
