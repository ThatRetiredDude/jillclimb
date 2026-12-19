//@ check-fail
//@ diagnostic-span: 5..20
pub fn charge(image: &mut jillclimb_sections::Image) {
    image.work = 0;
    //~^ ERROR E0616
}
