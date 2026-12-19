//@ check-fail
//@ diagnostic-span: 5..17
use jillclimb_module_jobs::AuthorizedLoad;
use jillclimb_module_state::ModuleStateHost;
fn retain<H: ModuleStateHost + 'static>(_load: AuthorizedLoad<'static, H>) {}
pub fn consume<H: ModuleStateHost + 'static>(load: AuthorizedLoad<'_, H>) {
    retain(load);
    //~^ ERROR E0521
}
