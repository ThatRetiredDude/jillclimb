//! Date interval parts through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn exercise(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// The formatter looks up the specific zone label at each instant,
/// preserving both sides of a forward transition in the range parts.
#[test]
fn seasonal_zone_labels() {
    exercise(include_str!("cases/seasonal_zone_labels.js"));
}

/// Specific names can change without an offset change. Numeric names
/// continue to reflect the actual offset and locale digits.
#[test]
fn stable_offset() {
    exercise(include_str!("cases/stable_offset.js"));
}

/// Both dates contribute their day. The longer common date fields and
/// the literals linking them to the interval have a shared source.
#[test]
fn date_fields_and_sources() {
    exercise(include_str!("cases/date_fields_and_sources.js"));
}

/// Equal rendered month initials and two-digit years can represent
/// distinct dates. Each stays attached to its own endpoint.
#[test]
fn ambiguous_date_labels() {
    exercise(include_str!("cases/ambiguous_date_labels.js"));
}

/// Day-first and year-first calendars retain their native field order.
/// A shared era following numeric dates also appears just once.
#[test]
fn calendar_intervals() {
    exercise(include_str!("cases/calendar_intervals.js"));
}

/// A common date and period can be shared for a time interval. Crossing
/// noon retains distinct periods even when the zone remains unchanged.
#[test]
fn time_intervals() {
    exercise(include_str!("cases/time_intervals.js"));
}

/// Flexible periods follow English morning and noon at the displayed
/// precision. An undisplayed minute cannot split a noon interval.
#[test]
fn day_period_precision() {
    exercise(include_str!("cases/day_period_precision.js"));
}

/// Twenty-four-hour patterns omit the day period. Single minute and second
/// widths and the combined clock width agree with their resolved options.
#[test]
fn clock_components() {
    exercise(include_str!("cases/clock_components.js"));
}

/// Zone and Link identifiers round-trip independently while labels and
/// historical offsets follow the primary identifier in each country.
#[test]
fn named_zone_identity() {
    exercise(include_str!("cases/named_zone_identity.js"));
}

/// The selected numbering system controls the fractional decimal mark.
/// Clock separators and part boundaries stay independent of that mark.
#[test]
fn localized_fraction() {
    exercise(include_str!("cases/localized_fraction.js"));
}

/// Zone translations use the same transition history in every locale.
/// Missing short forms fall back to a location or a localized UTC offset.
#[test]
fn translated_zone_labels() {
    exercise(include_str!("cases/translated_zone_labels.js"));
}
