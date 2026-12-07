//! Calendar year lengths, epochs and coordinate inverses.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_calendar_year::Rule;
use jillclimb_gregorian::Date;

const RULES: [Rule; 9] = [
    Rule::Gregorian(0),
    Rule::Gregorian(-543),
    Rule::Gregorian(1911),
    Rule::Alexandrian(0),
    Rule::Alexandrian(-276),
    Rule::Alexandrian(-5776),
    Rule::Indian,
    Rule::Persian,
    Rule::Hebrew,
];

/// New years have independent reference dates including the Hebrew
/// postponements and the distinct Coptic and Ethiopic epochs.
#[test]
fn anchors() {
    for (rule, y, iy, im, id) in [
        (Rule::Alexandrian(0), 1, 284, 8, 29),
        (Rule::Alexandrian(-276), 1, 8, 8, 27),
        (Rule::Alexandrian(-5776), 5501, 8, 8, 27),
        (Rule::Indian, 1922, 2000, 3, 21),
        (Rule::Indian, 1923, 2001, 3, 22),
        (Rule::Persian, 1, 622, 3, 21),
        (Rule::Persian, 1375, 1996, 3, 20),
        (Rule::Persian, 1404, 2025, 3, 21),
        (Rule::Hebrew, 1, -3760, 9, 7),
        (Rule::Hebrew, 5776, 2015, 9, 14),
        (Rule::Hebrew, 5784, 2023, 9, 16),
        (Rule::Hebrew, 5785, 2024, 10, 3),
    ] {
        assert_eq!(
            rule.year(y).date(1, 1),
            Date::new(iy, im, id),
            "{rule:?} {y}"
        );
    }
}

/// Month and year intervals are contiguous at the i32 extremes and through
/// a full Gregorian cycle straddling the year zero.
#[test]
fn continuity() {
    for rule in RULES {
        for y in (-401..=400).chain([i32::MIN, i32::MAX - 1, -271_821, 275_760]) {
            let year = rule.year(y);
            let next = rule.year(y + 1);
            assert_eq!(next.start() - year.start(), i64::from(year.days()));
            assert_eq!(
                rule.months_before_year(y + 1) - rule.months_before_year(y),
                i64::from(year.months())
            );
            let mut total = 0;
            for m in 1..=year.months() {
                let n = year.length(m).unwrap();
                assert!((5..=31).contains(&n));
                total += n;
                assert_eq!(year.date(m, n + 1), None);
            }
            assert_eq!(total, year.days());
            assert_eq!(year.length(0), None);
            assert_eq!(year.length(u32::MAX), None);
            for day in [year.start(), next.start() - 1] {
                if let Ok(day) = i32::try_from(day) {
                    assert_eq!(rule.at(Date::from_epoch_days(day)), year)
                }
            }
        }
    }
}

/// All six Hebrew year shapes occur and obey the 19-year month cycle.
#[test]
fn hebrew_patterns() {
    let mut shapes = std::collections::BTreeSet::new();
    for y in 5600..6000 {
        let year = Rule::Hebrew.year(y);
        shapes.insert(year.days());
        assert_eq!(
            Rule::Hebrew.months_before_year(y + 19) - Rule::Hebrew.months_before_year(y),
            235
        );
        assert_eq!(year.leap_month(), year.in_leap_year().then_some(6));
        assert!(!matches!(
            year.date(1, 1).unwrap().fields().day_of_week,
            3 | 5 | 7
        ));
    }
    assert_eq!(
        shapes.into_iter().collect::<Vec<_>>(),
        [353, 354, 355, 383, 384, 385]
    );
}
