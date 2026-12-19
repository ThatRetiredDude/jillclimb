//@ check-fail
//@ diagnostic-span: 13..39
use jillclimb_jobs::{RestoredRequests, QueueOwner};
pub fn restore(row: RestoredRequests, _owner: &QueueOwner) {
    let _ = row.into_owned((), _owner);
    //~^ ERROR E0277
}
