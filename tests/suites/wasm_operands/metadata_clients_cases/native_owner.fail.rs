//@ check-fail
//@ diagnostic-span: 6..24
use jillclimb_extension_operands::NativeTypes;
pub fn select<'a>(mut x: NativeTypes<'a>, y: NativeTypes<'a>) {
     let _ = x.at(0);
     x.types = y.types;
     //~^ ERROR E0616
     //~| ERROR E0616
     let _ = x.at(0);
}
