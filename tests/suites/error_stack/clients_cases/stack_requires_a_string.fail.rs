//@ check-fail
//@ diagnostic-span: 41..66
use jillclimb_prototype_setter::Setter;
use jillclimb_value::Value;
pub fn setter(value: Value) -> Setter { Setter::ErrorStack(value) }
//~^ ERROR E0308
