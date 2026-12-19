//@ check-pass
use jillclimb_extension_wasm::{Checkpoint, Modules, RevokedBridge};
pub fn grant<H: Modules, J: jillclimb::Runtime>(
    b: RevokedBridge<'_, H>, header: Checkpoint, realm: &jillclimb::Realm<'_, J>,
    service: jillclimb::ExtensionId,
) { let _ = b.trusted_rebind(realm, service); }
