//@ check-fail
//@ diagnostic-span: 19..34
use jillclimb_jobs::{QueueOwner, RestoredRequests};
pub fn install<K: jillclimb_jobs::StoredRequestKey>(key: K, links: RestoredRequests, owner: &QueueOwner) {
    let _ = links.into_owned(key);
    //~^ ERROR E0061
}
