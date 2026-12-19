//@ check-pass
use jillclimb::{ObjectHandle, ValueHandle, Runtime, Realm, ImportHost};
pub async fn run<H: Runtime + ImportHost>(realm: &Realm<'_,H>, f: ObjectHandle, v: ValueHandle) {
    let _ = realm.call(f, v, &[v]).await;
}
