//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_table::{Position, Table};
use jillclimb_policy::{Host, Fault};
pub fn edit<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, at: Position,
) -> Result<(), Fault<H::Error>> {
    table.row(at)?.target = Some(at.key);
    //~^ ERROR E0616
    let _ = table.node(at.key)?.active;
    Ok(())
}
