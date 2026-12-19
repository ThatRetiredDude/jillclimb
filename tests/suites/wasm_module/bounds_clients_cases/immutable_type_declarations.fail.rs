//@ check-fail
//@ diagnostic-span: 44..66
use willclimb_sections::Interning;
pub fn inspect(rows: &mut Interning<'_>) { rows.types.swap(0, 1); }
//~^ ERROR E0616
