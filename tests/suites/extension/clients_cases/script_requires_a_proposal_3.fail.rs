//@ check-fail
//@ diagnostic-span: 5..63
use jillclimb_extension::{ExtensionHost, HostCall, HostResult, ScriptEvaluation};
fn evaluate<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.detach_array_buffer(); call.evaluate_script()
    //~^ ERROR E0382
}
