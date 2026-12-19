//@ check-fail
//@ diagnostic-span: 13..28
use jillclimb::ExtensionHost;
use jillclimb_extension_values::Operand;
pub fn inspect<J: ExtensionHost>(input: Operand<'_, '_, J>) {
    let _ = input.decoded();
    //~^ ERROR E0599
}
