//@ check-pass
use jillclimb_jobs::{Import, Job};
pub fn finish(import: Import, _other: Job, namespace: jillclimb::ObjectId) -> Job {
    let promise = import.promise;
    Job::Imported { promise, result: Ok(namespace) }
}
