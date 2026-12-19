//@ check-fail
//@ diagnostic-span: 5..52
use jillclimb_programs::{CodeId, Load, Shared};
pub fn hit(shared: Shared<'_>, _other: CodeId) -> Option<Load> {
    let hit = shared.outcome()?;
    let mut hit = hit; hit.code = _other; Some(hit)
    //~^ ERROR E0616
}
