//@ check-pass
use jillclimb::ExtensionHost;
use jillclimb_extension_values::Operand;
pub fn inspect<J: ExtensionHost>(input: Operand<'_, '_, J>) {
    let _ = input.is_null();
}
