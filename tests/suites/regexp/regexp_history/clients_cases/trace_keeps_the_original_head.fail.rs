//@ check-fail
//@ diagnostic-span: 5..14
use jillclimb_gc::{Gc, Result};
use jillclimb_regexp_record::Head;
pub fn visit(source: &Head, target: &mut Head, gc: &mut Gc<'_>) -> Result {
    *source = source.traced(gc)?;
    //~^ ERROR E0594
    Ok(())
}
