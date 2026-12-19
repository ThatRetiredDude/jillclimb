//@ check-pass
use jillclimb_extension_operands::NativeType;
pub fn select(t: NativeType) { let _ = NativeType::exposed(t); }
