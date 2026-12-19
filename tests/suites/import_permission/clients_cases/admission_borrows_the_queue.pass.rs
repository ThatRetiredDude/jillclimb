//@ check-pass
use jillclimb_import_permission::ImportGrant;
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_module_jobs::pending;
pub fn inspect<H: JobHost>(queue: &mut Jobs<H>, grant: &ImportGrant) {
    if let Ok(Some(admitted)) = pending(queue, Some(grant)) {
        let _view = &*queue;
        let _ = admitted.import();
    }
}
