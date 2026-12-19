//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_module_graph::{CheckedLoad, Lookup};
use jillclimb_programs::Load;
pub fn cache(hit: CheckedLoad<'_>, _raw: Load) -> Lookup<'_, (), ()> {
    Lookup::Cached(_raw)
    //~^ ERROR E0308
}
