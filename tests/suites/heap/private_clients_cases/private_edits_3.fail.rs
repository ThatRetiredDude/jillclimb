//@ check-fail
//@ diagnostic-span: 5..38
use jillclimb_private_element::{Completion, StoredLink};

pub fn complete(link: &mut StoredLink, pair: Completion) {
    let _ = pair.install::<()>(link);
    let _ = pair.install::<()>(link);
    //~^ ERROR E0382
}
