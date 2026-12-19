//@ check-fail
//@ diagnostic-span: 13..40
pub fn write(out: &mut jillclimb_heap::UnitWriter<'_>) {
    let _ = out.0.split_off_first_mut();
    //~^ ERROR E0616
}
