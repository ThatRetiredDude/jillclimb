//@ check-pass
use jillclimb_realm_lease::{Lock, Slot, WriteLease};
pub fn edit<L: Lock<Slot<u32>> + Sync>(
    left: &mut WriteLease<'_, u32, L>, right: &mut WriteLease<'_, u32, L>,
) -> Option<()> {
    let (_, first) = left.edit()?;
    let (_, second) = right.edit()?;
    first.mark();
    second.mark();
    Some(())
}
