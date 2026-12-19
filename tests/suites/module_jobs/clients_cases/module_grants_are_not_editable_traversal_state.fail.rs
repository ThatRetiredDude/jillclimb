//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_table::{Position, Table};
use jillclimb_policy::{Host, Fault};
pub fn edit<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, at: Position,
) -> Result<(), Fault<H::Error>> {
    table.row(at)?.binding = None;
    //~^ ERROR E0594
    let _ = table.node(at.key)?.active;
    Ok(())
}
