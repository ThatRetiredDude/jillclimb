//@ check-pass
use jillclimb_extension::{HostResume, PendingCall, Target};
use jillclimb_value::Value;
fn resume(pending: PendingCall, _raw: HostResume) -> Target {
    Target::Resume(pending, Ok(Value::Null))
}
