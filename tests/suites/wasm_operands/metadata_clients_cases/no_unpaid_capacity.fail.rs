//@ check-fail
//@ diagnostic-span: 51..65
use jillclimb_extension_snapshot::{Catalog, Modules};
pub fn read<H: Modules>(b: &mut Catalog<'_, H>) { b.capacity = 3; }
//~^ ERROR E0616
