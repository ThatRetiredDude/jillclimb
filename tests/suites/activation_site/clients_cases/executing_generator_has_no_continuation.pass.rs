//@ check-pass
use jillclimb_activation_site::{Site, SuspendedAt, SyncResume};
use jillclimb_heap::GeneratorState;

fn resume(site: Site) -> Option<SyncResume> {
    site.sync_resume(SuspendedAt::Yield)
}
