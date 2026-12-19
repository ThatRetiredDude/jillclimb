//@ check-fail
//@ diagnostic-span: 55..58
use jillclimb_extension::{ExtensionHost, HostBuiltin, HostCall, HostInput};

fn invoke<H: ExtensionHost>(call: HostCall<'_, H>, raw: jillclimb_value::Value) {
    let _ = raw;
    let input = HostInput::Argument(0);
    let _ = call.call_builtin(HostBuiltin::JsonParse, raw, 1, input);
    //~^ ERROR E0308
}
