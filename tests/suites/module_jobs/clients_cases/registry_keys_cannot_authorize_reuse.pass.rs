//@ check-pass
use jillclimb_module_state::Pending;
pub fn inspect<H: jillclimb_jobs::JobHost>(root: Pending<'_, H>, _key: u32) {
    let _ = root.import();
}
