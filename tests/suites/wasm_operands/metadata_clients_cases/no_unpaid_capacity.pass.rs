//@ check-pass
use jillclimb_extension_snapshot::{Catalog, Modules};
pub fn read<H: Modules>(b: &mut Catalog<'_, H>) { let _ = b.capacity(); }
