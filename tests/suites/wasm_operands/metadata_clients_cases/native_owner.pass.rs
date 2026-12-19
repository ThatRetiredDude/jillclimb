//@ check-pass
use jillclimb_extension_operands::NativeTypes;
pub fn select<'a>(mut x: NativeTypes<'a>, y: NativeTypes<'a>) {
     let _ = x.at(0);
     x = y;
     let _ = x.at(0);
}
