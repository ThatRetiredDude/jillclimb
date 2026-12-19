//@ check-pass
use jillclimb_jobs::{QueueOwner, RestoredRequests};
pub fn install<K: jillclimb_jobs::StoredRequestKey>(key: K, links: RestoredRequests, owner: &QueueOwner) {
    let _ = links.into_owned(key, owner);
}
