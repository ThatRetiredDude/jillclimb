//@ check-fail
//@ diagnostic-span: 22..37
use jillclimb_programs::{CodeId, Load, Shared};
pub fn hit(shared: Shared<'_>, _other: CodeId) -> Option<Load> {
    let hit = shared.outcome(_other)?;
    //~^ ERROR E0061
    Some(hit)
}
