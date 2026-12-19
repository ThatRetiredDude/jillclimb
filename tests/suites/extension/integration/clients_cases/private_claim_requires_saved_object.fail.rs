//@ check-fail
//@ diagnostic-span: 43..50
use jillclimb::{ExtensionId,Realm,Runtime,ObjectHandle,SavedObject};
pub fn claim<H:Runtime>(realm:&Realm<'_,H>,live:ObjectHandle,saved:SavedObject,id:ExtensionId){
    let _ = realm.claim_restored_function(live,id, || Ok(()));
    //~^ ERROR E0308
}
