//@ check-pass
use jillclimb_date::{DateValue, Time};
use jillclimb_heap::ObjectKind;
pub fn slot() -> ObjectKind {
    ObjectKind::Date(DateValue::new(Time::clip(1.5)))
}
