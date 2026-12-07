//! Calendar fields after observable property conversion.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_calendar_fields::{CalendarFields, Error, Kind};
use jillclimb_temporal::{Calendar, Date, MonthCode, Overflow};

fn fields(y: i32, m: u32, d: u32) -> CalendarFields<'static> {
    CalendarFields {
        year: Some(y),
        month: Some(m),
        day: Some(d),
        ..CalendarFields::default()
    }
}

fn date(y: i32, m: u32, d: u32) -> Date {
    Date::new(y, m, d).unwrap()
}

/// Missing required fields take precedence over unknown eras or month codes.
/// Explicit year and month must agree with any era pair and code.
#[test]
fn required_and_consistent() {
    let cal = Calendar::Gregory;
    let resolve = |bag: CalendarFields<'_>| bag.resolve(cal, Kind::Date, Overflow::Constrain, None);
    let bad = MonthCode::new(42, false).unwrap();
    assert_eq!(
        resolve(CalendarFields {
            month_code: Some(bad),
            day: Some(1),
            ..CalendarFields::default()
        }),
        Err(Error::Type)
    );
    let bc = [0x62, 0x63];
    let bag = CalendarFields {
        era: Some(&bc),
        era_year: Some(5),
        ..fields(-4, 2, 29)
    };
    assert_eq!(resolve(bag), Ok(date(-4, 2, 29)));
    assert_eq!(
        resolve(CalendarFields {
            year: Some(4),
            ..bag
        }),
        Err(Error::Range)
    );
    assert_eq!(
        resolve(CalendarFields {
            era_year: None,
            ..bag
        }),
        Err(Error::Type)
    );
    assert_eq!(
        resolve(CalendarFields {
            era: Some(&[]),
            ..bag
        }),
        Err(Error::Range)
    );
    assert_eq!(
        resolve(CalendarFields {
            era: Some(&[]),
            day: None,
            ..bag
        }),
        Err(Error::Type)
    );
    assert_eq!(
        resolve(CalendarFields {
            month_code: MonthCode::new(3, false),
            ..bag
        }),
        Err(Error::Range)
    );
    assert_eq!(resolve(fields(1, 0, 1)), Err(Error::Range));
    assert_eq!(resolve(fields(1, 1, 0)), Err(Error::Range));
    assert_eq!(resolve(fields(1, u32::MAX, u32::MAX)), Ok(date(1, 12, 31)));
}

/// An ISO month-day accepts a year outside Temporal's range. Other calendars
/// require that the supplied year contain a representable day.
#[test]
fn range_endpoints() {
    let md = |cal, y| fields(y, 2, 29).resolve(cal, Kind::MonthDay, Overflow::Constrain, None);
    assert_eq!(md(Calendar::Iso, i32::MIN), Ok(date(1972, 2, 29)));
    assert_eq!(md(Calendar::Iso, i32::MAX), Ok(date(1972, 2, 28)));
    assert_eq!(md(Calendar::Gregory, i32::MIN), Err(Error::Range));
    assert_eq!(md(Calendar::Gregory, i32::MAX), Err(Error::Range));
    assert_eq!(md(Calendar::Gregory, -271_821), Ok(date(1972, 2, 28)));
    assert_eq!(md(Calendar::Gregory, -271_822), Err(Error::Range));
    let partial = fields(-271_821, 4, 1);
    assert_eq!(
        partial.resolve(Calendar::Iso, Kind::Date, Overflow::Reject, None),
        Err(Error::Range)
    );
    assert_eq!(
        partial.resolve(Calendar::Iso, Kind::YearMonth, Overflow::Reject, None),
        Ok(date(-271_821, 4, 1))
    );
    assert_eq!(
        fields(275_760, 9, 30).resolve(Calendar::Iso, Kind::YearMonth, Overflow::Reject, None),
        Ok(date(275_760, 9, 1))
    );
    for &cal in Calendar::ALL {
        for year in [i32::MIN, i32::MAX] {
            assert_eq!(
                fields(year, 1, 1).resolve(cal, Kind::Date, Overflow::Constrain, None),
                Err(Error::Range)
            );
        }
        if cal == Calendar::Iso {
            continue;
        }
        for (day, dir) in [(-100_000_001, -1), (100_000_000, 1)] {
            let y = cal.fields(Date::from_epoch_days(day)).year;
            fields(y, 1, 1)
                .resolve(cal, Kind::MonthDay, Overflow::Reject, None)
                .unwrap();
            assert_eq!(
                fields(y + dir, 1, 1).resolve(cal, Kind::MonthDay, Overflow::Reject, None),
                Err(Error::Range)
            );
        }
    }
}

/// A month code alone identifies a non-ISO month-day without a year.
/// An explicit ordinal requires the year even when accompanied by a code.
#[test]
fn month_day() {
    let mut bag = fields(2001, 2, 29);
    let resolve =
        |bag: CalendarFields<'_>, cal| bag.resolve(cal, Kind::MonthDay, Overflow::Constrain, None);
    assert_eq!(resolve(bag, Calendar::Iso), Ok(date(1972, 2, 28)));
    bag.year = None;
    assert_eq!(resolve(bag, Calendar::Iso), Ok(date(1972, 2, 29)));
    assert_eq!(resolve(bag, Calendar::Gregory), Err(Error::Type));
    bag.month_code = MonthCode::new(2, false);
    assert_eq!(resolve(bag, Calendar::Gregory), Err(Error::Type));
    bag.month = None;
    assert_eq!(resolve(bag, Calendar::Gregory), Ok(date(1972, 2, 29)));
    bag.month_code = MonthCode::new(5, true);
    bag.day = Some(30);
    let cal = Calendar::Hebrew;
    let result = resolve(bag, cal).unwrap();
    assert_eq!(result.fields().year, 1970);
    assert_eq!(cal.fields(result).day, 30);
    bag.year = Some(5785);
    let ordinary = cal.fields(resolve(bag, cal).unwrap());
    assert_eq!(ordinary.month_code.to_string(), "M06");
    assert_eq!(ordinary.day, 29);
    assert_eq!(
        bag.resolve(cal, Kind::MonthDay, Overflow::Reject, None),
        Err(Error::Range)
    );
}

/// Partial fields override their alternatives. A missing leap month
/// constrains in the new year, then the day is limited to that month.
#[test]
fn merge() {
    let cal = Calendar::Hebrew;
    let base = cal.date(5784, 6, 30).unwrap();
    let mut partial = CalendarFields {
        year: Some(5785),
        ..CalendarFields::default()
    };
    let resolve =
        |bag: CalendarFields<'_>, overflow| bag.resolve(cal, Kind::Date, overflow, Some(base));
    assert_eq!(
        resolve(partial, Overflow::Constrain),
        Ok(cal.date(5785, 6, 29).unwrap())
    );
    assert_eq!(resolve(partial, Overflow::Reject), Err(Error::Range));
    partial.month = Some(1);
    assert_eq!(
        resolve(partial, Overflow::Reject),
        Ok(cal.date(5785, 1, 30).unwrap())
    );
    partial.month_code = MonthCode::new(5, true);
    assert_eq!(resolve(partial, Overflow::Constrain), Err(Error::Range));
    partial.month = Some(6);
    assert_eq!(
        resolve(partial, Overflow::Constrain),
        Ok(cal.date(5785, 6, 29).unwrap())
    );
    let era = b"reiwa".map(u16::from);
    let changed = CalendarFields {
        era: Some(&era),
        era_year: Some(1),
        ..CalendarFields::default()
    };
    assert_eq!(
        changed.resolve(
            Calendar::Japanese,
            Kind::Date,
            Overflow::Reject,
            Some(date(2020, 1, 1))
        ),
        Ok(date(2019, 1, 1))
    );
    let changed = CalendarFields {
        era: None,
        ..changed
    };
    assert_eq!(
        changed.resolve(
            Calendar::Japanese,
            Kind::Date,
            Overflow::Reject,
            Some(date(2020, 1, 1))
        ),
        Err(Error::Type)
    );
}

/// A missing month is reported before an invalid era without echoing it.
/// ISO ignores era fields and can merge the receiver's year and month.
#[test]
fn era_errors_and_inherited_fields() {
    let era = b"private".map(u16::from);
    let fields = CalendarFields {
        era: Some(&era),
        era_year: Some(1),
        day: Some(29),
        ..CalendarFields::default()
    };
    let base = date(2024, 2, 1);
    for (receiver, kind, message) in [
        (None, Error::Type, "incomplete calendar fields"),
        (Some(base), Error::Range, "invalid calendar fields"),
    ] {
        let error = fields
            .resolve(Calendar::Gregory, Kind::Date, Overflow::Reject, receiver)
            .unwrap_err();
        assert_eq!(error, kind);
        assert_eq!(error.to_string(), message);
        assert!(std::error::Error::source(&error).is_none());
    }
    assert_eq!(
        fields.resolve(Calendar::Iso, Kind::Date, Overflow::Reject, Some(base)),
        Ok(date(2024, 2, 29))
    );
}
