//@ check-pass
use willclimb::Value;
use willclimb_task::{NonNullRef, RecordCell};

pub fn issue(value: Value) -> Option<RecordCell> {
    let checked = NonNullRef::new(value)?;
    Some(RecordCell::Required(checked))
}
