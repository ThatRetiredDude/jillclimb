//@ check-fail
//@ diagnostic-span: 18..43
use jillclimb_extension_wasm::{CatalogEntry, Modules};
pub fn keep<H: Modules>(host: &H, entry: CatalogEntry<H>, raw: willclimb::Module<H>) {
    let _ = host.retain(CatalogEntry(raw));
    //~^ ERROR E0423
}
