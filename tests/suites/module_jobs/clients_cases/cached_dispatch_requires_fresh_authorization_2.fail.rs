//@ check-fail
//@ diagnostic-span: 5..80
use jillclimb_module_jobs::{AuthorizedLoad, Dispatch};
use jillclimb_module_state::ModuleStateHost;
use jillclimb_programs::Load;
pub fn dispatch<H: ModuleStateHost>(authorized: AuthorizedLoad<'_, H>, _hit: Load) -> Dispatch<'_, H, ()> {
    let _ = Dispatch::<H, ()>::Cached(authorized); Dispatch::Cached(authorized)
    //~^ ERROR E0382
}
