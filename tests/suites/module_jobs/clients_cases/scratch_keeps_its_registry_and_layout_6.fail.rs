//@ check-fail
//@ diagnostic-span: 5..38
use jillclimb_table::{ModuleSlot, Retained, Table};
use jillclimb_policy::{Fault, Host};
pub fn inspect<H: Host, B: AsRef<[u8]>>(
    table: &mut Table<'_, H, B>, retained: Retained<'_>, _slots: &mut [ModuleSlot],
) -> Result<(), Fault<H::Error>> {
    use jillclimb_module_graph::Plan;
    //~^ ERROR E0603
    let _ = retained.read();
    Ok(())
}
