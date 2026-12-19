//@ check-fail
//@ diagnostic-span: 21..59
use jillclimb_jobs::{Import, Job};
pub fn finish(import: Import, _other: Job, namespace: jillclimb::ObjectId) -> Job {
    let promise = import.promise;
    Job::Imported { promise, realm: _other.realm(), result: Ok(namespace) }
    //~^ ERROR E0559
}
