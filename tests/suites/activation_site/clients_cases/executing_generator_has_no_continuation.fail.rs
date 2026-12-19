//@ check-fail
//@ diagnostic-span: 22..47
use jillclimb_activation_site::{Site, SuspendedAt, SyncResume};
use jillclimb_heap::GeneratorState;

fn resume(site: Site) -> Option<SyncResume> {
    site.sync_resume(GeneratorState::Executing)
    //~^ ERROR E0308
}
