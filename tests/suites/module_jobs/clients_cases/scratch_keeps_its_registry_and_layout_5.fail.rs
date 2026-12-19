//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_table::{ModuleSlot, Retained, Table};
use jillclimb_policy::{Fault, Host};
pub fn inspect<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, retained: Retained<'_>, _slots: &mut [ModuleSlot],
) -> Result<(), Fault<H::Error>> {
    let _ = &mut table.slots;
    //~^ ERROR E0616
    let _ = retained.read();
    Ok(())
}
