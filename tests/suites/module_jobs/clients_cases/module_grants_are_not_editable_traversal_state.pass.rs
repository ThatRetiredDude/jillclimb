//@ check-pass
use jillclimb_table::{Position, Table};
use jillclimb_policy::{Host, Fault};
pub fn edit<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, at: Position,
) -> Result<(), Fault<H::Error>> {
    let _ = table.row(at)?.binding;
    let _ = table.node(at.key)?.active;
    Ok(())
}
