//@ check-fail
//@ diagnostic-span: 35..44
use willclimb::module::Reader;
pub fn edit(r: &mut Reader<'_>) { r.pos = 0; }
//~^ ERROR E0609
