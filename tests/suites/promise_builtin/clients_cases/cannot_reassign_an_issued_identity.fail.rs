//@ check-fail
//@ diagnostic-span: 5..24
pub fn identity(item: &mut jillclimb_promise_elements::Element) {
    item.id = item.id();
    //~^ ERROR E0616
}
