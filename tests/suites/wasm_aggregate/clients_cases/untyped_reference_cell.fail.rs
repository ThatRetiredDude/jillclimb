//@ check-fail
//@ diagnostic-span: 5..47
use willclimb::{Reference, Value};
use willclimb_task::RecordCell;
pub fn field(reference: Reference) -> RecordCell {
    RecordCell::Mutable(Value::Ref(reference))
    //~^ ERROR E0308
}
