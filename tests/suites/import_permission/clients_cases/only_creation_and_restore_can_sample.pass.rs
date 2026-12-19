//@ check-pass
use jillclimb::{Runtime, ImportHost, ImportPermission};
pub fn decide<H: Runtime, P: ImportHost>(_host: &H, provider: &P) -> bool {
    provider.imports().granted()
}
