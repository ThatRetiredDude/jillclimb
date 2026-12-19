//@ check-fail
//@ diagnostic-span: 5..66
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, ScriptEvaluation};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    HostResult::EvaluateScript(jillclimb_value::StringId::new(0))
    //~^ ERROR E0308
}
