//@ check-fail
//@ diagnostic-span: 24..47
use jillclimb::{CapturedCheckpoint,RootKey,Realm,Runtime};
pub fn recover<H:Runtime>(realm:&Realm<'_,H>,image:&CapturedCheckpoint, live:RootKey) {
    if let Some(saved)=image.object(live.id()) {
    //~^ ERROR E0308
        let _ = realm.restored_object(saved);
    }
}
