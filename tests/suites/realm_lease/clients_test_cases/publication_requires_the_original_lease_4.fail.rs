//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_realm_lease::{Lock, Slot, WriteLease};
pub fn edit<L: Lock<Slot<u32>> + Sync>(
    left: &mut WriteLease<'_, u32, L>, right: &mut WriteLease<'_, u32, L>,
) -> Option<()> {
    let (_, first) = left.edit()?;
    let (_, second) = right.edit()?;
    first.mark();
    core::mem::swap(first, second);
    //~^ ERROR E0308
    Some(())
}
