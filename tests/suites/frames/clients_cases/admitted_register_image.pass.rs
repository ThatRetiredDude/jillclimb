//@ check-pass
use jillclimb_registers::Image;
use jillclimb_value::Value;
pub fn edit<B: AsRef<[Value]> + AsMut<[Value]>>(image: &mut Image<B>) {
    let _ = image.write();
}
