//@ check-fail
//@ diagnostic-span: 13..41
use jillclimb::{ObjectHandle, ValueHandle, Runtime, Realm, ImportHost};
pub async fn run<H: Runtime + ImportHost>(realm: &Realm<'_,H>, f: ObjectHandle, v: ValueHandle) {
    let _ = realm.call(f, v.raw(), &[v]).await;
    //~^ ERROR E0308
}
