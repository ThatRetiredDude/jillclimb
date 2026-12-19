//@ check-fail
//@ diagnostic-span: 5..20
use jillclimb::{Runtime, ImportHost, ImportPermission};
pub fn decide<H: Runtime, P: ImportHost>(_host: &H, provider: &P) -> bool {
    _host.imports().granted()
    //~^ ERROR E0599
}
