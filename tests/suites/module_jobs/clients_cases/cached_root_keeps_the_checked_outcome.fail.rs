//@ check-fail
//@ diagnostic-span: 5..49
use jillclimb_module_graph::{CheckedLoad, Lookup};
use jillclimb_programs::Load;
pub fn cache(hit: CheckedLoad<'_>, _raw: Load) -> Lookup<'_, (), ()> {
    let _ = hit.into_load(); Lookup::Cached(hit)
    //~^ ERROR E0061
}
