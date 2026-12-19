//@ check-fail
//@ diagnostic-span: 13..42
use jillclimb_module_state::Pending;
pub fn inspect<H: jillclimb_jobs::JobHost>(root: Pending<'_, H>, _key: u32) {
    let _ = Pending { key: _key, ..root };
    //~^ ERROR E0560
}
