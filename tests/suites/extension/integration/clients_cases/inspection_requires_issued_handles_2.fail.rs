//@ check-fail
//@ diagnostic-span: 19..41
use jillclimb::{BigIntHandle, StringHandle, ObjectHandle, Runtime, Realm, ImportHost};
pub fn read<H: Runtime + ImportHost>(realm: &Realm<'_, H>, o: ObjectHandle, s: StringHandle, n: BigIntHandle) {
    let _ = realm.promise_result(o);
    let _ = realm.inspect_object(o.id(), &[]);
    //~^ ERROR E0308
    let _ = realm.preview_object(o, 0, |_,_| core::ops::ControlFlow::Break(()));
    let _ = realm.with_string(s, |_| ());
    let _ = realm.with_bigint(n, |_,_| ());
}
