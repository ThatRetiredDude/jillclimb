//! Calendar names, eras, leap days and month codes.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_calendar::{Calendar, MonthCode, Overflow};
use jillclimb_gregorian::Date;

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Snapshot tokens stay unique as the sorted inventory grows.
/// Calendar identifiers ignore ASCII case only.
#[test]
fn names_and_tokens() {
    assert_eq!(Calendar::Iso.token(), 0);
    assert_eq!(Calendar::Gregory.token(), 1);
    assert!(Calendar::NAMES.is_sorted_by(|a, b| a < b));
    for &calendar in Calendar::ALL {
        assert_eq!(Calendar::from_token(calendar.token()), Some(calendar));
        assert_eq!(
            Calendar::parse(&units(&calendar.name().to_ascii_uppercase())),
            Some(calendar)
        );
    }
    assert_eq!(Calendar::from_token(255), None);
    for id in ["", "gregorian", " İSO8601", "iso-8601", "iso8601 ", "other"] {
        assert_eq!(Calendar::parse(&units(id)), None);
    }
    assert_eq!(Calendar::parse(&[0xd800]), None);
}

/// Month code syntax is checked separately from membership in a calendar.
#[test]
fn month_codes() {
    for number in 0..=99 {
        for leap in [false, true] {
            let Some(code) = MonthCode::new(number, leap) else {
                assert_eq!(number, 0);
                assert!(!leap);
                continue;
            };
            assert_eq!(MonthCode::parse(&units(&code.to_string())), Some(code));
            assert_eq!(
                Calendar::Gregory.ordinal_month(1972, code, Overflow::Constrain),
                (!leap && (1..=12).contains(&number)).then_some(number)
            );
        }
    }
    for code in [
        "", "M00", "m01", "M1", "M000", "M01l", "M01LL", "M١2", "+01",
    ] {
        assert_eq!(MonthCode::parse(&units(code)), None);
    }
    assert_eq!(MonthCode::new(100, false), None);
    assert_eq!(MonthCode::parse(&[0x4d, 0x30, 0xd800]), None);
}

/// A Japanese era can start mid-year. Era input is lenient outside the
/// usual range but accepts only the canonical spelling or a declared alias.
#[test]
fn eras() {
    use Calendar::{Buddhist, Gregory, Japanese, Roc};
    for (cal, y, m, d, era, era_year) in [
        (Gregory, 0, 1, 1, "bce", 1),
        (Gregory, 1, 1, 1, "ce", 1),
        (Roc, 1911, 12, 31, "broc", 1),
        (Roc, 1912, 1, 1, "roc", 1),
        (Buddhist, -544, 1, 1, "be", -1),
        (Japanese, 1872, 12, 31, "ce", 1872),
        (Japanese, 1873, 1, 1, "meiji", 6),
        (Japanese, 1912, 7, 29, "meiji", 45),
        (Japanese, 1912, 7, 30, "taisho", 1),
        (Japanese, 1926, 12, 24, "taisho", 15),
        (Japanese, 1926, 12, 25, "showa", 1),
        (Japanese, 1989, 1, 7, "showa", 64),
        (Japanese, 1989, 1, 8, "heisei", 1),
        (Japanese, 2019, 4, 30, "heisei", 31),
        (Japanese, 2019, 5, 1, "reiwa", 1),
    ] {
        let fields = cal.fields(Date::new(y, m, d).unwrap());
        assert_eq!(fields.era, Some(era));
        assert_eq!(fields.era_year, Some(era_year));
        assert_eq!(cal.year(&units(era), era_year), Some(fields.year));
        assert_eq!(fields.week, None);
    }
    assert_eq!(Gregory.year(&units("bc"), 1), Some(0));
    assert_eq!(Gregory.year(&units("BC"), 1), None);
    assert_eq!(Japanese.year(&units("heisei"), 33), Some(2021));
    assert_eq!(Japanese.year(&units("meiji"), 0), Some(1867));
    assert_eq!(Japanese.year(&units("ad"), 1995), Some(1995));
    assert_eq!(Roc.year(&units("bc"), 1), None);
    assert_eq!(Buddhist.year(&units("be"), -7), Some(-7));
    assert_eq!(Gregory.year(&units("bce"), i32::MIN), None);
    assert_eq!(Japanese.year(&units("reiwa"), i32::MAX), None);
    assert!(!Calendar::Iso.supports_era());
}

/// ISO alone defines week numbering. Gregorian relatives share annual
/// day counts and the 1972 leap-day reference despite distinct year labels.
#[test]
fn gregorian_relatives() {
    let jan = Date::new(2021, 1, 1).unwrap();
    let iso = Calendar::Iso.fields(jan);
    assert_eq!(iso.week, Some((2020, 53)));
    assert_eq!(iso.day_of_week, 5);
    assert_eq!(iso.era, None);
    let leap = Date::new(2000, 2, 29).unwrap();
    for (calendar, year) in [
        (Calendar::Iso, 2000),
        (Calendar::Gregory, 2000),
        (Calendar::Buddhist, 2543),
        (Calendar::Roc, 89),
        (Calendar::Japanese, 2000),
    ] {
        let fields = calendar.fields(leap);
        assert_eq!(fields.year, year);
        assert!(fields.in_leap_year);
        assert_eq!(fields.day_of_year, 60);
        assert_eq!(fields.days_in_month, 29);
        assert_eq!(fields.days_in_year, 366);
        assert_eq!(calendar.year_month(leap), Date::new(2000, 2, 1));
        assert_eq!(
            calendar.month_day(fields.month_code, 30, Overflow::Constrain),
            Date::new(1972, 2, 29)
        );
        assert_eq!(
            calendar.month_day(fields.month_code, 30, Overflow::Reject),
            None
        );
        assert_eq!(
            calendar.month_day(fields.month_code, 0, Overflow::Constrain),
            None
        );
        assert_eq!(calendar.date(year, 2, 30), None);
    }
}

/// Every supported calendar round-trips both ordinal endpoints. Guest
/// arithmetic years beyond the representation cannot wrap into a valid date.
#[test]
fn extremes() {
    for &calendar in Calendar::ALL {
        for day in [
            i32::MIN,
            -100_000_001,
            -100_000_000,
            -1,
            0,
            1,
            100_000_000,
            i32::MAX,
        ] {
            let date = Date::from_epoch_days(day);
            let f = calendar.fields(date);
            assert_eq!(calendar.date(f.year, f.month, f.day), Some(date));
            assert_eq!(
                calendar.ordinal_month(f.year, f.month_code, Overflow::Reject),
                Some(f.month)
            );
            assert_eq!(
                calendar.days_in_month(f.year, f.month),
                Some(f.days_in_month)
            );
            assert_eq!(
                calendar.months_before_year(f.year + 1) - calendar.months_before_year(f.year),
                i64::from(f.months_in_year)
            );
        }
        for y in [i32::MIN, i32::MAX] {
            assert_eq!(calendar.date(y, 1, 1), None);
            assert_eq!(calendar.date(y, u32::MAX, 1), None);
            assert_eq!(calendar.days_in_month(y, 0), None);
        }
    }
}

/// Calendar aliases share tokens and each epoch projects through its own
/// era system. Ethiopian years before 1 count forward in the Amete Alem era.
#[test]
fn calendar_epochs() {
    assert_eq!(
        Calendar::parse(&units("ETHIOPIC-AMETE-ALEM")),
        Some(Calendar::Ethioaa)
    );
    assert_eq!(
        Calendar::parse(&units("ISLAMICC")),
        Some(Calendar::IslamicCivil)
    );
    assert_eq!(Calendar::parse(&units("islamic")), None);
    for (cal, year, month, day, era) in [
        (Calendar::Coptic, 1686, 4, 23, Some("am")),
        (Calendar::Ethiopic, 1962, 4, 23, Some("am")),
        (Calendar::Ethioaa, 7462, 4, 23, Some("aa")),
        (Calendar::Indian, 1891, 10, 11, Some("shaka")),
        (Calendar::Persian, 1348, 10, 11, Some("ap")),
        (Calendar::Hebrew, 5730, 4, 23, Some("am")),
        (Calendar::IslamicCivil, 1389, 10, 22, Some("ah")),
        (Calendar::IslamicTbla, 1389, 10, 23, Some("ah")),
        (Calendar::UmAlQura, 1389, 10, 22, Some("ah")),
        (Calendar::Chinese, 1969, 11, 24, None),
        (Calendar::Dangi, 1969, 11, 24, None),
    ] {
        let f = cal.fields(Date::from_epoch_days(0));
        assert_eq!((f.year, f.month, f.day), (year, month, day));
        assert_eq!(f.era, era);
        assert_eq!(f.era_year, era.map(|_| year));
        assert_eq!(cal.supports_era(), era.is_some());
        assert_eq!(cal.date(year, month, day), Some(Date::from_epoch_days(0)));
    }
    for (cal, year, era, era_year) in [
        (Calendar::IslamicCivil, 0, "bh", 1),
        (Calendar::UmAlQura, -2, "bh", 3),
        (Calendar::Ethiopic, 0, "aa", 5500),
        (Calendar::Ethiopic, -5501, "aa", -1),
        (Calendar::Coptic, -1, "am", -1),
        (Calendar::Hebrew, 0, "am", 0),
    ] {
        let date = cal.date(year, 1, 1).unwrap();
        let f = cal.fields(date);
        assert_eq!((f.era, f.era_year), (Some(era), Some(era_year)));
        assert_eq!(cal.year(&units(era), era_year), Some(year));
    }
}

/// Hebrew constrains a missing leap month forward; Chinese and Dangi
/// constrain backward. A different leap insertion still affects the ordinal.
#[test]
fn leap_codes() {
    for (cal, year, number, missing, expected) in [
        (Calendar::Hebrew, 5784, 5, 5785, 6),
        (Calendar::Chinese, 2017, 6, 2018, 6),
        (Calendar::Dangi, 2017, 5, 2018, 5),
        (Calendar::Chinese, 2033, 11, 2017, 12),
    ] {
        let code = MonthCode::new(number, true).unwrap();
        assert_eq!(
            cal.ordinal_month(year, code, Overflow::Reject),
            Some(number + 1)
        );
        assert_eq!(cal.month_code(year, number + 1), Some(code));
        assert_eq!(cal.ordinal_month(missing, code, Overflow::Reject), None);
        assert_eq!(
            cal.ordinal_month(missing, code, Overflow::Constrain),
            Some(expected)
        );
    }
    let intercalary = MonthCode::new(13, false).unwrap();
    assert!(Calendar::Coptic.supports_code(intercalary));
    assert!(!Calendar::Hebrew.supports_code(intercalary));
    assert!(!Calendar::Chinese.supports_code(intercalary));
}

/// Leap month reference dates include pre-1972 leap years, the most
/// recent day 30, and the month straddling ISO years 2033 and 2034.
#[test]
fn reference_dates() {
    for (cal, text, day, iso_year) in [
        (Calendar::Hebrew, "M05L", 1, 1970),
        (Calendar::Chinese, "M03", 30, 1966),
        (Calendar::Dangi, "M03", 30, 1968),
        (Calendar::Chinese, "M10L", 29, 1984),
        (Calendar::Dangi, "M07L", 30, 1938),
        (Calendar::Chinese, "M11L", 10, 2033),
        (Calendar::Chinese, "M11L", 11, 2034),
    ] {
        let code = MonthCode::parse(&units(text)).unwrap();
        let date = cal.month_day(code, day, Overflow::Reject).unwrap();
        assert_eq!(date.fields().year, iso_year);
        assert_eq!(
            (cal.fields(date).month_code, cal.fields(date).day),
            (code, day)
        );
    }
    for (text, day) in [("M01L", 1), ("M12L", 1), ("M02L", 30), ("M11L", 30)] {
        let code = MonthCode::parse(&units(text)).unwrap();
        let cal = Calendar::Chinese;
        assert_eq!(cal.month_day(code, day, Overflow::Reject), None);
        let date = cal.month_day(code, day, Overflow::Constrain).unwrap();
        assert_eq!(
            cal.fields(date).month_code,
            MonthCode::new(code.number(), false).unwrap()
        );
        assert_eq!(cal.fields(date).day, day);
    }
}

/// Every supported code can be constrained to a stable reference date.
#[test]
fn reference_coverage() {
    for &cal in Calendar::ALL {
        for month in 1..=13 {
            for leap in [false, true] {
                let code = MonthCode::new(month, leap).unwrap();
                if !cal.supports_code(code) {
                    continue;
                }
                for day in 1..=31 {
                    let date = cal
                        .month_day(code, day, Overflow::Constrain)
                        .unwrap_or_else(|| panic!("{cal:?} {code} {day}"));
                    let f = cal.fields(date);
                    assert_eq!(
                        cal.month_day(f.month_code, f.day, Overflow::Reject),
                        Some(date)
                    );
                    if let Some(strict) = cal.month_day(code, day, Overflow::Reject) {
                        assert_eq!(strict, date);
                        assert_eq!((f.month_code, f.day), (code, day));
                    }
                }
            }
        }
    }
}
