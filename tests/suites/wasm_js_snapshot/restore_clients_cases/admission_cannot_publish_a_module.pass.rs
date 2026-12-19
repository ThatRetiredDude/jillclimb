//@ check-pass
use jillclimb_extension_wasm::RestoreModules;
pub fn decode<H: RestoreModules>(host: &H, _image: willclimb::Module<H>) {
    let _ = host.reserve_modules(1);
}
