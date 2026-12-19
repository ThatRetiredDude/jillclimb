//@ check-fail
//@ diagnostic-span: 13..36
use jillclimb_extension_wasm::{Modules, RevokedBridge};
pub fn grant<H: Modules, J: jillclimb::Runtime>(
    b: RevokedBridge<'_, H>, unpaired: RevokedBridge<'_, H, ()>, realm: &jillclimb::Realm<'_, J>, service: jillclimb::ExtensionId,
) { let _ = unpaired.trusted_rebind(realm, service); }
//~^ ERROR E0599
