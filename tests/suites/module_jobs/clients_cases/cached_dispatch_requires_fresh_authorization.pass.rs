//@ check-pass
use jillclimb_module_jobs::{AuthorizedLoad, Dispatch};
use jillclimb_module_state::ModuleStateHost;
use jillclimb_programs::Load;
pub fn dispatch<H: ModuleStateHost>(authorized: AuthorizedLoad<'_, H>, _hit: Load) -> Dispatch<'_, H, ()> {
    Dispatch::Cached(authorized)
}
