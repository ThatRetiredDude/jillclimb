//@ check-fail
//@ diagnostic-span: 18..29
use jillclimb_extension_wasm::{CatalogEntry, Modules};
pub fn keep<H: Modules>(host: &H, entry: CatalogEntry<H>, raw: willclimb::Module<H>) {
    let _ = host.retain(raw);
    //~^ ERROR E0308
}
