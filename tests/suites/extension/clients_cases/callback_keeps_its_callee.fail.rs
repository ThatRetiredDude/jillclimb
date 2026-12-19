//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_extension::{PendingCall, Target};
use jillclimb_value::{ObjectId, Value};
fn resume(pending: PendingCall, _other: ObjectId) -> Target {
    Target::Resume(_other, pending, Err(Value::Null))
    //~^ ERROR E0061
}
