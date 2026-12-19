//@ check-fail
//@ diagnostic-span: 5..55
use jillclimb_gc::{Gc, Result};
use jillclimb_suspension::{ParkedFrames, Slot};
use jillclimb_value::Value;

fn visit(
    table: &mut ParkedFrames<u32, Vec<Value>, Vec<Slot<u32, Vec<Value>>>>,
    gc: &mut Gc<'_>,
) -> Result {
    let trace = table.gc_trace(gc, |_| None)?;
    let _ = table.gc_trace(gc, |_| None); trace.visit(0, gc, |saved, _| {
    //~^ ERROR E0499
        let _ = saved.registers[0];
        Ok(())
    })
}
