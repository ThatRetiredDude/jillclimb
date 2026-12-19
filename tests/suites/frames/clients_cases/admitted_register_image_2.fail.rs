//@ check-fail
//@ diagnostic-span: 13..30
use jillclimb_registers::Image;
use jillclimb_value::Value;
pub fn edit<B: AsRef<[Value]> + AsMut<[Value]>>(image: &mut Image<B>) {
    let _ = &mut image.layout;
    //~^ ERROR E0616
}
