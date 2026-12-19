//@ check-fail
//@ diagnostic-span: 13..18
use jillclimb_extension::{ExtensionHost, HostBuiltin, HostCall, HostInput, HostResult};

pub fn select<'a, H: ExtensionHost>(
    first: HostCall<'a, H>,
    other: HostCall<'_, H>,
) -> Option<HostResult<'a, H>> {
    let input = HostInput::Argument(0);
    let reply = first.call_builtin(HostBuiltin::JsonParse, input, 1, input).ok()?;
    let _ = first.call_builtin(HostBuiltin::JsonStringify, input, 2, input);
    //~^ ERROR E0382
    Some(reply)
}
