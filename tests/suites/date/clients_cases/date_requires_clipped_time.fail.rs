//@ check-fail
//@ diagnostic-span: 22..25
use jillclimb_date::{DateValue, Time};
use jillclimb_heap::ObjectKind;
pub fn slot() -> ObjectKind {
    ObjectKind::Date(1.5)
    //~^ ERROR E0308
}
