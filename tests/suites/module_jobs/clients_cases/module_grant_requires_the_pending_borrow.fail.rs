//@ check-fail
//@ diagnostic-span: 5..60
use jillclimb_table::{ModuleKey, Table, Walk};
use jillclimb_policy::{Budget, Host, Fault, Reservation};
pub async fn publish<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, memory: &mut Reservation<'_>, root: ModuleKey,
) -> Result<(), Fault<H::Error>> {
    let _ = Table::<H,B>::pending; let mut walk = Walk::new(root, table, memory)?;
    //~^ ERROR E0624
    let (at, mut pending) = walk.pending().await?.ok_or(Fault::InvalidState)?;
    let _ = pending.input().request();
    pending.grant(at.key)
}
