//@ check-fail
//@ diagnostic-span: 5..37
use jillclimb_private_element::{Completion, StoredLink};

pub fn complete(link: &mut StoredLink, pair: Completion) {
    let _ = pair.install::<()>(link);
    let _ = StoredLink::new(**link);
    //~^ ERROR E0061
}
