//@ check-fail
//@ diagnostic-span: 34..51
use jillclimb_extension_operands::NativeType;
pub fn operand() -> NativeType { NativeType(0x16f) }
//~^ ERROR E0423
