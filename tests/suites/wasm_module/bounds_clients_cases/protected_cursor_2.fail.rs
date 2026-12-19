//@ check-fail
//@ diagnostic-span: 35..52
use willclimb::module::Reader;
pub fn edit(r: &mut Reader<'_>) { r.remaining = &[]; }
//~^ ERROR E0616
