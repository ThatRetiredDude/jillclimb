//@ check-pass
use jillclimb_programs::{CodeId, Load, Shared};
pub fn hit(shared: Shared<'_>, _other: CodeId) -> Option<Load> {
    let hit = shared.outcome()?;
    Some(hit)
}
