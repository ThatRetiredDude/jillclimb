//@ check-pass
use jillclimb_module_graph::{CheckedLoad, Lookup};
use jillclimb_programs::Load;
pub fn cache(hit: CheckedLoad<'_>, _raw: Load) -> Lookup<'_, (), ()> {
    Lookup::Cached(hit)
}
