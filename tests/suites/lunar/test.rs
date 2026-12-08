//! Conversion invariants through the lunar calendar interface.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_gregorian::Date;
use jillclimb_lunar::{Lunar, Year};

const ALL: [Lunar; 5] = [
    Lunar::Chinese,
    Lunar::Dangi,
    Lunar::IslamicCivil,
    Lunar::IslamicTbla,
    Lunar::UmAlQura,
];

fn start(year: Year) -> Date {
    Date::from_epoch_days(i32::try_from(year.start).unwrap())
}

fn check(calendar: Lunar, year: i32) {
    let entry = calendar.year(year);
    let next = calendar.year(year + 1);
    assert_eq!(entry.year, year);
    assert_eq!(entry.start + i64::from(entry.days()), next.start);
    let months = entry.months();
    assert_eq!(
        calendar.months_before_year(year + 1) - calendar.months_before_year(year),
        i64::from(months)
    );
    let mut days = 0;
    for m in 1..=months {
        let length = entry.length(m).unwrap();
        assert!((29..=30).contains(&length));
        days += length;
    }
    assert_eq!(entry.days(), days);
    assert!(matches!(days,353..=355 | 383..=385));
    assert_eq!(entry.length(0), None);
    assert_eq!(entry.length(months + 1), None);
    assert_eq!(entry.length(u32::MAX), None);
    if let Ok(day) = i32::try_from(entry.start) {
        assert_eq!(calendar.at(Date::from_epoch_days(day)), entry);
    }
    if let Ok(day) = i32::try_from(next.start - 1) {
        assert_eq!(calendar.at(Date::from_epoch_days(day)), entry);
    }
}

/// Recorded years join both neighboring arithmetic intervals without missing
/// or repeated days or month ordinals.
#[test]
fn recorded_years() {
    for calendar in ALL {
        for year in 1298..=2104 {
            check(calendar, year);
        }
    }
    for year in 1300..=1600 {
        assert!(
            (Lunar::UmAlQura.year(year).start - Lunar::IslamicCivil.year(year).start).abs() <= 1
        );
    }
}

/// Chinese and Dangi leap-month and new-year dates may differ. The 2033
/// leap eleventh month follows the first eleven numbered months.
#[test]
fn east_asian() {
    assert_eq!(
        start(Lunar::Chinese.year(1997)),
        Date::new(1997, 2, 7).unwrap()
    );
    assert_eq!(
        start(Lunar::Dangi.year(1997)),
        Date::new(1997, 2, 8).unwrap()
    );
    assert_eq!(Lunar::Chinese.year(2017).leap_month, Some(7));
    assert_eq!(Lunar::Dangi.year(2017).leap_month, Some(6));
    for calendar in [Lunar::Chinese, Lunar::Dangi] {
        assert_eq!(calendar.year(2033).leap_month, Some(12));
        assert_eq!(calendar.year(2033).length(12), Some(29));
        assert_eq!(calendar.months_before_year(1900), 0);
        assert_eq!(calendar.months_before_year(2103), 2511);
    }
}

/// Both tabular epochs and the Saudi month lengths are distinct. Eleven
/// leap days recur every 30 tabular years, including before the epoch.
#[test]
fn hijri() {
    assert_eq!(
        start(Lunar::IslamicCivil.year(1)),
        Date::new(622, 7, 19).unwrap()
    );
    assert_eq!(
        start(Lunar::IslamicTbla.year(1)),
        Date::new(622, 7, 18).unwrap()
    );
    assert_eq!(
        start(Lunar::UmAlQura.year(1446)),
        Date::new(2024, 7, 7).unwrap()
    );
    assert_eq!(Lunar::UmAlQura.year(1446).length(1), Some(29));
    for year in -61..=61 {
        let a = Lunar::IslamicCivil.year(year);
        let b = Lunar::IslamicCivil.year(year + 30);
        assert_eq!(b.start - a.start, 10631);
        let leap = [2, 5, 7, 10, 13, 16, 18, 21, 24, 26, 29].contains(&year.rem_euclid(30));
        assert_eq!(a.days(), if leap { 355 } else { 354 });
        assert_eq!(Lunar::IslamicTbla.year(year).start, a.start - 1);
        assert_eq!(Lunar::UmAlQura.year(year), a);
    }
}

/// Epoch-day and arithmetic-year extremes remain bounded and continuous.
/// A deterministic sample covers years outside the historical tables.
#[test]
fn wide_dates() {
    for calendar in ALL {
        for year in [i32::MIN, i32::MAX - 1, -271_821, 275_760] {
            check(calendar, year);
        }
        let mut state = 0x835e_91a7u32;
        for day in [i32::MIN, -100_000_001, -1, 0, 100_000_001, i32::MAX]
            .into_iter()
            .chain((0..4096).map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.cast_signed()
            }))
        {
            let entry = calendar.at(Date::from_epoch_days(day));
            assert!(entry.start <= i64::from(day));
            assert!(i64::from(day) < entry.start + i64::from(entry.days()));
            check(calendar, entry.year);
        }
    }
}
