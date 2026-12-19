//@ check-fail
//@ diagnostic-span: 13..36
use jillclimb_extension_wasm::Modules;
pub fn retain<H: Modules>(host: &H, image: jillclimb_extension_wasm::CatalogEntry<H>) {
    let _ = host.reserve_modules(1);
    //~^ ERROR E0599
}
