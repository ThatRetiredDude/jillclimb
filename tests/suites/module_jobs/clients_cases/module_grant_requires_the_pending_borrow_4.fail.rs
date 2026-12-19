//@ check-fail
//@ diagnostic-span: 5..77
use jillclimb_table::{ModuleKey, Table, Walk};
use jillclimb_policy::{Budget, Host, Fault, Reservation};
pub async fn publish<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, memory: &mut Reservation<'_>, root: ModuleKey,
) -> Result<(), Fault<H::Error>> {
    let mut walk = Walk::new(root, table, memory)?;
    let (at, mut pending) = walk.pending().await?.ok_or(Fault::InvalidState)?;
    pending.input().budget.release(jillclimb_policy::live::MemoryBytes, 1)?;
    //~^ ERROR E0616
    pending.grant(at.key)
}
