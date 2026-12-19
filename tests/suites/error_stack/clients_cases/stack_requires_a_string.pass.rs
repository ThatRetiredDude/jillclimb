//@ check-pass
use jillclimb_prototype_setter::Setter;
use jillclimb_value::Value;
pub fn setter(value: Value) -> Setter { Setter::IteratorTag(value) }
