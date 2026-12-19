//@ check-pass
use jillclimb_module_jobs::AuthorizedLoad;
use jillclimb_module_state::ModuleStateHost;
fn retain<H: ModuleStateHost + 'static>(_load: AuthorizedLoad<'static, H>) {}
pub fn consume<H: ModuleStateHost + 'static>(load: AuthorizedLoad<'_, H>) {
    drop(load);
}
