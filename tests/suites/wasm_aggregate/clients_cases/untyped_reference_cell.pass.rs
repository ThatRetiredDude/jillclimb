//@ check-pass
use willclimb::{Reference, Value};
use willclimb_task::RecordCell;
pub fn field(reference: Reference) -> RecordCell {
    RecordCell::Immutable(Value::Ref(reference))
}
