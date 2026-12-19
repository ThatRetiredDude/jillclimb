//@ check-pass
use jillclimb_heap::ObjectKind;
pub fn inspect(kind: ObjectKind) {
    if let ObjectKind::HostFunction(_, place) = kind {
        let _ = place;
    }
}
