//@ check-pass
use jillclimb_private_element::{Completion, StoredLink};

pub fn complete(link: &mut StoredLink, pair: Completion) {
    let _ = pair.install::<()>(link);
    // update
}
