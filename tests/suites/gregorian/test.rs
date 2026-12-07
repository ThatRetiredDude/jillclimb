//! Calendar transitions and ordinal representation limits.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_gregorian::{Date, days_in_month};

/// Every day of a Gregorian cycle before the epoch and both ordinal
/// endpoints round-trip. No month or day is implicitly balanced.
#[test]
fn ordinal_inverse() {
    for day in (-146_097..=0).chain([i32::MIN, i32::MAX]) {
        let date = Date::from_epoch_days(day);
        let fields = date.fields();
        assert_eq!(Date::new(fields.year, fields.month, fields.day), Some(date));
        assert!((1..=7).contains(&fields.day_of_week));
        assert!((1..=53).contains(&date.iso_week().1));
    }
    for (year, month, day) in [
        (1900, 2, 29),
        (2000, 2, 30),
        (2024, 0, 1),
        (2024, 13, 1),
        (0, 1, 0),
        (i32::MAX, 4, 1),
        (i32::MIN, 4, 1),
    ] {
        assert_eq!(Date::new(year, month, day), None);
    }
    assert_eq!(days_in_month(0, 2), Some(29));
    assert_eq!(days_in_month(-100, 2), Some(28));
    assert_eq!(days_in_month(-400, 2), Some(29));
    assert_eq!(days_in_month(1, u32::MAX), None);
}

/// Weeks start on Monday, and the week containing January 4 is week one.
#[test]
fn week_year_edges() {
    for (year, month, day, week_year, week, weekday) in [
        (2021, 1, 1, 2020, 53, 5),
        (2022, 1, 2, 2021, 52, 7),
        (2012, 12, 31, 2013, 1, 1),
        (2004, 12, 31, 2004, 53, 5),
        (1970, 1, 1, 1970, 1, 4),
        (1, 1, 1, 1, 1, 1),
        (0, 1, 1, -1, 52, 6),
    ] {
        let date = Date::new(year, month, day).unwrap();
        assert_eq!(date.iso_week(), (week_year, week));
        assert_eq!(date.fields().day_of_week, weekday);
    }
}
