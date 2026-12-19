//@ check-pass
use willclimb::module::Reader;
pub fn edit(r: &mut Reader<'_>) { let _ = r.position(); }
