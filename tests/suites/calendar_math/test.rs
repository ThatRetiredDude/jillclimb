//! Calendar arithmetic through the date duration interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_calendar::{Calendar, Overflow};
use jillclimb_calendar_math::DateDuration;
use jillclimb_duration::{Duration, Unit};
use jillclimb_gregorian::Date;

fn date(y: i32, m: u32, d: u32) -> Date {
    Date::new(y, m, d).unwrap()
}

/// The day is regulated after both year and month arithmetic. Weeks and
/// days are applied afterwards, independently of unbalanced time fields.
#[test]
fn regulation_order() {
    let leap = date(2020, 2, 29);
    let raw = Duration::new([1.0, 1.0, 1.0, 2.0, 48.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
    let add = DateDuration::from_duration(raw);
    assert_eq!(add.head(), [1.0, 1.0, 1.0]);
    for calendar in [Calendar::Iso, Calendar::Japanese, Calendar::Roc] {
        assert_eq!(
            add.add_to(calendar, leap, Overflow::Reject),
            Some(date(2021, 4, 7))
        );
        let year = DateDuration {
            years: 1,
            ..DateDuration::default()
        };
        assert_eq!(year.add_to(calendar, leap, Overflow::Reject), None);
        assert_eq!(
            year.add_to(calendar, leap, Overflow::Constrain),
            Some(date(2021, 2, 28))
        );
    }
}

/// Whole units compare the original day even if the candidate day would
/// not exist. The result need not be symmetric under argument reversal.
#[test]
fn differences_compare_unregulated_dates() {
    for (from, to, years, months, days) in [
        (date(2021, 1, 31), date(2021, 2, 28), 0, 0, 28),
        (date(2021, 3, 31), date(2021, 2, 28), 0, -1, 0),
        (date(2020, 2, 29), date(2021, 2, 28), 0, 11, 30),
        (date(2020, 2, 29), date(2021, 3, 1), 1, 0, 1),
        (date(2021, 3, 1), date(2020, 2, 29), -1, 0, -1),
    ] {
        let diff = DateDuration::until(Calendar::Iso, from, to, Unit::Year).unwrap();
        assert_eq!(
            diff,
            DateDuration {
                years,
                months,
                weeks: 0,
                days
            }
        );
    }
    let today = date(2000, 3, 1);
    let past = date(2000, 2, 21);
    let week = DateDuration::until(Calendar::Iso, today, past, Unit::Week).unwrap();
    assert_eq!((week.weeks, week.days), (-1, -2));
    assert_eq!(
        DateDuration::until(Calendar::Iso, today, past, Unit::Hour),
        None
    );
}

/// Both endpoints are inclusive. Unrepresentable increments fail without
/// wrapping or looping in proportion to the size of the requested jump.
#[test]
fn large_durations() {
    let low = Date::from_epoch_days(-100_000_001);
    let high = Date::from_epoch_days(100_000_000);
    for &calendar in Calendar::ALL {
        for (start, end, sign) in [(low, high, 1), (high, low, -1)] {
            let diff = DateDuration::until(calendar, start, end, Unit::Month).unwrap();
            assert_eq!(diff.add_to(calendar, start, Overflow::Constrain), Some(end));
            let one = DateDuration {
                days: sign,
                ..DateDuration::default()
            };
            assert_eq!(one.add_to(calendar, end, Overflow::Constrain), None);
        }
        for n in [i64::MIN, i64::MAX] {
            for add in [
                DateDuration {
                    years: n,
                    ..DateDuration::default()
                },
                DateDuration {
                    months: n,
                    ..DateDuration::default()
                },
                DateDuration {
                    weeks: n,
                    ..DateDuration::default()
                },
                DateDuration {
                    days: n,
                    ..DateDuration::default()
                },
            ] {
                assert_eq!(add.add_to(calendar, high, Overflow::Constrain), None);
            }
        }
    }
}

/// Signed differences add back to their destination over the whole
/// Temporal interval, including variable-length calendar years.
#[test]
fn signed_round_trips() {
    let mut state = 0x7fa3_81deu32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        Date::from_epoch_days(state.cast_signed() % 100_000_000)
    };
    for &calendar in Calendar::ALL {
        for _ in 0..256 {
            let start = next();
            let end = next();
            for largest in [Unit::Year, Unit::Month, Unit::Week, Unit::Day] {
                let diff = DateDuration::until(calendar, start, end, largest).unwrap();
                for part in [diff.years, diff.months, diff.weeks, diff.days] {
                    assert!(part == 0 || part.cmp(&0) == end.cmp(&start));
                }
                assert_eq!(diff.add_to(calendar, start, Overflow::Constrain), Some(end));
            }
        }
    }
}

/// When a year lacks a leap month, addition constrains forward in Hebrew
/// and backward in Chinese and Dangi. Differences compare the original code.
#[test]
fn missing_leap_months() {
    for (calendar, start, earlier, later) in [
        (
            Calendar::Hebrew,
            date(2024, 2, 24),
            date(2023, 3, 8),
            date(2025, 3, 15),
        ),
        (
            Calendar::Chinese,
            date(2023, 4, 5),
            date(2022, 3, 17),
            date(2024, 3, 24),
        ),
        (
            Calendar::Dangi,
            date(2023, 4, 5),
            date(2022, 3, 17),
            date(2024, 3, 24),
        ),
    ] {
        assert!(calendar.fields(start).month_code.leap());
        let replacement_direction = if calendar == Calendar::Hebrew { 1 } else { -1 };
        for (years, end) in [(-1, earlier), (1, later)] {
            let one_year = DateDuration {
                years,
                ..DateDuration::default()
            };
            assert_eq!(one_year.add_to(calendar, start, Overflow::Reject), None);
            assert_eq!(
                one_year.add_to(calendar, start, Overflow::Constrain),
                Some(end)
            );
            let diff = DateDuration::until(calendar, start, end, Unit::Year).unwrap();
            let reverse = DateDuration::until(calendar, end, start, Unit::Year).unwrap();
            if years == replacement_direction {
                assert_eq!(diff, one_year);
                assert_eq!(
                    (reverse.years, reverse.months, reverse.days),
                    (-years, -years, 0)
                );
            } else {
                assert_eq!((diff.years, diff.months, diff.days), (0, 12 * years, 0));
                assert_eq!(
                    (reverse.years, reverse.months, reverse.days),
                    (0, -12 * years, 0)
                );
            }
        }
    }
}

/// The short thirteenth month can have six days. Reject only when the
/// final month after both year and month offsets lacks the original day.
#[test]
fn thirteenth_month() {
    let cal = Calendar::Coptic;
    let start = cal.date(3, 13, 6).unwrap();
    let mut add = DateDuration {
        years: 1,
        ..DateDuration::default()
    };
    assert_eq!(add.add_to(cal, start, Overflow::Reject), None);
    assert_eq!(
        add.add_to(cal, start, Overflow::Constrain),
        cal.date(4, 13, 5)
    );
    add.months = 1;
    assert_eq!(add.add_to(cal, start, Overflow::Reject), cal.date(5, 1, 6));
}
