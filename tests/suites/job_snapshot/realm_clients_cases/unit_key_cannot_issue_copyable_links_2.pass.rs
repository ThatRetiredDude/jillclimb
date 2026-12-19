//@ check-pass
use jillclimb_jobs::{RestoredRequests, QueueOwner};
pub fn restore(row: RestoredRequests, _owner: &QueueOwner) {
    let _ = row.into_queue();
}
