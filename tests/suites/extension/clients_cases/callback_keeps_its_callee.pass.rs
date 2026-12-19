//@ check-pass
use jillclimb_extension::{PendingCall, Target};
use jillclimb_value::{ObjectId, Value};
fn resume(pending: PendingCall, _other: ObjectId) -> Target {
    Target::Resume(pending, Err(Value::Null))
}
