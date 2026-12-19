//@ check-fail
//@ diagnostic-span: 44..54
use jillclimb::{ExtensionId, HandleId, Realm, Runtime, SavedObject};

pub fn native<H: Runtime>(
    realm: &Realm<'_, H>,
    _untrusted: HandleId,
    _saved: SavedObject,
    service: ExtensionId,
) {
    let _ = realm.claim_restored_extension(_untrusted, service, || Ok(()));
    //~^ ERROR E0308
}
