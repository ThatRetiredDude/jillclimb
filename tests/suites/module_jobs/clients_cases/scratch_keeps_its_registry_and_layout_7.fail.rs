//@ check-fail
//@ diagnostic-span: 13..29
use jillclimb_table::{ModuleSlot, Retained, Table};
use jillclimb_policy::{Fault, Host};
pub fn inspect<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, retained: Retained<'_>, _slots: &mut [ModuleSlot],
) -> Result<(), Fault<H::Error>> {
    let _ = table.bytes();
    let _ = retained.write();
    //~^ ERROR E0599
    Ok(())
}
