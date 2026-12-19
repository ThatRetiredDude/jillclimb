//@ check-fail
//@ diagnostic-span: 9..25
use jillclimb_heap::ObjectKind;
pub fn inspect(kind: ObjectKind) {
    if let ObjectKind::HostFunction(_, place) = kind {
        let _ = place.0;
        //~^ ERROR E0616
    }
}
