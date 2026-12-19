//@ check-fail
//@ diagnostic-span: 23..44
use jillclimb::{CapturedCheckpoint,RootKey,Realm,Runtime};
pub fn recover<H:Runtime>(realm:&Realm<'_,H>,image:&CapturedCheckpoint, live:RootKey) {
    if let Some(saved)=image.object(live) {
        let _ = realm.restored_object(live);
        //~^ ERROR E0308
    }
}
