//@ check-pass
use jillclimb_gc::{Gc, Result};
use jillclimb_regexp_record::Head;
pub fn visit(source: &Head, target: &mut Head, gc: &mut Gc<'_>) -> Result {
    *target = source.traced(gc)?;
    Ok(())
}
