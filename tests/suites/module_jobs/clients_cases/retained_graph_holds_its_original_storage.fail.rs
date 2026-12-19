//@ check-fail
//@ diagnostic-span: 5..46
use jillclimb_module_graph::ModuleSlot;
use jillclimb_policy::{Host, Reservation};
use jillclimb_table::{Retained, LinkError};
pub async fn inspect<H: Host>(
    host: &H, memory: Reservation<'_>, storage: &mut [ModuleSlot]
) -> Result<(), LinkError<H::Error>> {
    let (linked, ()) = Retained::link::<_, &[u8], _>(
        host, memory, &[], storage, async |_, _| Ok(())
    ).await?;
    storage.reverse(); let _ = linked.read();
    //~^ ERROR E0499
    storage.reverse();
    Ok(())
}
