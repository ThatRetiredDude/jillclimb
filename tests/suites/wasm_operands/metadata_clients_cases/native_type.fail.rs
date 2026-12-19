//@ check-fail
//@ diagnostic-span: 52..67
use jillclimb_extension_operands::NativeType;
pub fn select(t: NativeType) { let _ = NativeType::exposed(0x017f); }
//~^ ERROR E0308
