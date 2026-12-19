//@ check-pass
use jillclimb_extension::{ExtensionHost, HostBuiltin, HostCall, HostInput};

fn invoke<H: ExtensionHost>(call: HostCall<'_, H>, raw: jillclimb_value::Value) {
    let _ = raw;
    let input = HostInput::Argument(0);
    let _ = call.call_builtin(HostBuiltin::JsonParse, input, 1, input);
}
