//@ check-fail
//@ diagnostic-span: 5..121
use jillclimb_table::{ModuleKey, Table, Walk};
use jillclimb_policy::{Budget, Host, Fault, Reservation};
pub async fn publish<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, memory: &mut Reservation<'_>, root: ModuleKey,
) -> Result<(), Fault<H::Error>> {
    let mut peer = Budget::new(&Default::default()); core::mem::swap(&mut **memory, &mut peer); let mut walk = Walk::new(root, table, memory)?;
    //~^ ERROR E0277
    let (at, mut pending) = walk.pending().await?.ok_or(Fault::InvalidState)?;
    let _ = pending.input().request();
    pending.grant(at.key)
}
