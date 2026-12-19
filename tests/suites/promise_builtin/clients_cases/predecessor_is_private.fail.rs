//@ check-fail
//@ diagnostic-span: 13..98
pub fn inspect(item: jillclimb_promise_elements::Element) {
    let _ = jillclimb_promise_elements::Link::Following { first: item.id(), previous: item.id() };
    //~^ ERROR E0603
}
