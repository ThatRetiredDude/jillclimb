//@ check-fail
//@ diagnostic-span: 27..44
use jillclimb_regexp_record::Field;
pub fn field() -> Field { Field::Capture(0) }
//~^ ERROR E0599
