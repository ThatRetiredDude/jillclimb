//@ check-fail
//@ diagnostic-span: 13..29
use jillclimb_extension_wasm::{Bridge, Modules, RevokedBridge};
pub fn send<H: Modules, J: jillclimb::ExtensionHost>(
    revoked: &mut RevokedBridge<'_, H>, b: &mut Bridge<'_, H>, call: jillclimb::HostCall<'_, J>,
) { let _ = revoked.dispatch(call); }
//~^ ERROR E0599
