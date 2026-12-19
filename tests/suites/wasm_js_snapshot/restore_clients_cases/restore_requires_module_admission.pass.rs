//@ check-pass
use jillclimb_extension_wasm::Modules;
pub fn retain<H: Modules>(host: &H, image: jillclimb_extension_wasm::CatalogEntry<H>) {
    let _ = host.retain(image);
}
