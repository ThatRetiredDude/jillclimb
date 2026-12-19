//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_private_element::{Completion, StoredLink};

pub fn complete(link: &mut StoredLink, pair: Completion) {
    let _ = pair.install::<()>(link);
    link.member = link.member;
    //~^ ERROR E0594
}
