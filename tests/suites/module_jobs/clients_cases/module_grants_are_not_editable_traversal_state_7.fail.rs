//@ check-fail
//@ diagnostic-span: 5..43
use jillclimb_table::{Position, Table};
use jillclimb_policy::{Host, Fault};
pub fn edit<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, at: Position,
) -> Result<(), Fault<H::Error>> {
    *table.row_mut(at)? = *table.row(at)?;
    //~^ ERROR E0599
    let _ = table.node(at.key)?.active;
    Ok(())
}
