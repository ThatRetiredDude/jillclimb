//@ check-pass
use jillclimb_heap::ObjectKind;
pub fn registry(cleanup: jillclimb_value::ObjectId) -> ObjectKind {
    ObjectKind::FinalizationRegistry { cleanup }
}
