//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, ScriptEvaluation};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    call.evaluate_script()
}
