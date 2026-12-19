//@ check-fail
//@ diagnostic-span: 38..45
use jillclimb_number_unit::{SingleUnit, Unit};
pub fn hour() -> Unit { Unit::single("hours") }
//~^ ERROR E0308
