//@ check-fail
//@ diagnostic-span: 5..53
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, ScriptEvaluation};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    HostResult::EvaluateScript(ScriptEvaluation(()))
    //~^ ERROR E0423
}
