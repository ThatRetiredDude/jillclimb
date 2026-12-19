//@ check-fail
//@ diagnostic-span: 13..25
use jillclimb_extension::{HostResume, PendingCall, Target};
use jillclimb_value::Value;
fn resume(pending: PendingCall, _raw: HostResume) -> Target {
    Target::Resume(_raw, Ok(Value::Null))
    //~^ ERROR E0308
}
