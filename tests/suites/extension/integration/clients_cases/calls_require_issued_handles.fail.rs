//@ check-fail
//@ diagnostic-span: 13..40
use jillclimb::{ObjectHandle, ValueHandle, Runtime, Realm, ImportHost};
pub async fn run<H: Runtime + ImportHost>(realm: &Realm<'_,H>, f: ObjectHandle, v: ValueHandle) {
    let _ = realm.call(f.id(), v, &[v]).await;
    //~^ ERROR E0308
}
