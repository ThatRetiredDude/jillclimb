//@ check-fail
//@ diagnostic-span: 55..72
use jillclimb_extension_snapshot::{Catalog, Modules};
pub fn read<H: Modules>(b: &Catalog<'_, H>) { let _ = b.buffer.as_ref(); }
//~^ ERROR E0616
