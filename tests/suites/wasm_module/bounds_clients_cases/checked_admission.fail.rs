//@ check-fail
//@ diagnostic-span: 20..28
use willclimb::{Host, Module};
pub fn check<H: Host>(module: &Module<H>, host: &H) {
    let _ = module.admitted(host);
    //~^ ERROR E0599
}
