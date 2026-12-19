//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_temporal::Calendar;
use jillclimb_temporal_fields::Fields;
pub fn resume(fields: &mut Fields, calendar: Calendar) {
    fields.calendar = calendar;
    //~^ ERROR E0616
}
