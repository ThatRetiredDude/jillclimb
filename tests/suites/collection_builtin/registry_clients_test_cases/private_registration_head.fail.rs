//@ check-fail
//@ diagnostic-span: 38..64
use jillclimb_heap::ObjectKind;
pub fn registry(cleanup: jillclimb_value::ObjectId) -> ObjectKind {
    ObjectKind::FinalizationRegistry { cleanup, last: Some(1) }
    //~^ ERROR E0559
}
