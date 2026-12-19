//@ check-fail
//@ diagnostic-span: 13..32
use jillclimb_extension_wasm::RestoreModules;
pub fn decode<H: RestoreModules>(host: &H, _image: willclimb::Module<H>) {
    let _ = host.retain(_image);
    //~^ ERROR E0599
}
