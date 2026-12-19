//@ check-fail
//@ diagnostic-span: 43..119
use jillclimb_heap::{PrivateBinding, PrivateFunctions};
use jillclimb_value::{ObjectId, PrivateId};

fn store(class: ObjectId, name: PrivateId, functions: PrivateFunctions) -> PrivateBinding {
    PrivateBinding::Method { class, name, element: jillclimb_heap::PrivateElement::Field(jillclimb_value::Value::Null), is_static: false }
    //~^ ERROR E0308
}
