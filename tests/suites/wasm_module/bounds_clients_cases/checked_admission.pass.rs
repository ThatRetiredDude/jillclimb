//@ check-pass
use willclimb::{Host, Module};
pub fn check<H: Host>(module: &Module<H>, host: &H) {
    let _ = module.checked_image(host);
}
