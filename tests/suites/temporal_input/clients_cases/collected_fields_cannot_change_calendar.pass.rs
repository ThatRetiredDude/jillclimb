//@ check-pass
use jillclimb_temporal::Calendar;
use jillclimb_temporal_fields::Fields;
pub fn resume(fields: &mut Fields, calendar: Calendar) {
    let _ = (fields.supports_era(), calendar);
}
