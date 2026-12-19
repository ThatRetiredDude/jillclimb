//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_module_graph::{CheckedLoad, Lookup};
use jillclimb_programs::Load;
pub fn cache(hit: CheckedLoad<'_>, _raw: Load) -> Lookup<'_, (), ()> {
    let _ = hit.load; Lookup::Cached(hit)
    //~^ ERROR E0616
}
