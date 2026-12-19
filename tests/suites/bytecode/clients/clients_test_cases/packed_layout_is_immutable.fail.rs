//@ check-fail
//@ diagnostic-span: 19..35
pub fn resize(image: &mut jillclimb_sections::Image) {
    let _ = image.layout.constants;
    //~^ ERROR E0616
}
