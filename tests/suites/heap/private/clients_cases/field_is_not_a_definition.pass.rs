//@ check-pass
use jillclimb_heap::{PrivateBinding, PrivateFunctions};
use jillclimb_value::{ObjectId, PrivateId};

fn store(class: ObjectId, name: PrivateId, functions: PrivateFunctions) -> PrivateBinding {
    PrivateBinding::Method { class, name, element: functions, is_static: false }
}
