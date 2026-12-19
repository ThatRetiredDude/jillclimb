//@ check-fail
//@ diagnostic-span: 5..26
pub fn keep(mut keys: jillclimb_heap::KeyArray) {
    let _ = &mut keys.id;
    //~^ ERROR E0616
}
