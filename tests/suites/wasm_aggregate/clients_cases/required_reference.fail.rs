//@ check-fail
//@ diagnostic-span: 22..37
use willclimb::Value;
use willclimb_task::{NonNullRef, RecordCell};

pub fn issue(value: Value) -> Option<RecordCell> {
    let checked = NonNullRef::new(value)?;
    Some(RecordCell::Required(value))
    //~^ ERROR E0308
}
