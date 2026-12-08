#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_date::{Components, Moment, Time, full_year};

const LIMIT: i64 = 8_640_000_000_000_000;

fn at(year: i32, month: u32, day: u32) -> Time {
    Time::make(
        f64::from(year),
        f64::from(month),
        f64::from(day),
        0.0,
        0.0,
        0.0,
        0.0,
    )
    .unwrap()
}

/// `TimeClip` checks the range, truncates toward zero and normalizes signed zero.
#[test]
fn clipping() {
    for value in [i64::MIN, -LIMIT - 1, LIMIT + 1, i64::MAX] {
        assert!(Time::from_millis(value).is_none());
    }
    for value in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -8_640_000_000_000_001.0,
        8_640_000_000_000_001.0,
    ] {
        assert!(Time::clip(value).is_none());
    }
    for value in [-LIMIT, -LIMIT + 1, -1, 0, 1, LIMIT - 1, LIMIT] {
        let time = Time::from_millis(value).unwrap();
        assert_eq!(Time::clip(time.number()), Some(time));
        assert_eq!(time.as_millis(), value);
    }
    assert_eq!(Time::clip(-1.9).unwrap().as_millis(), -1);
    for value in [-0.999, -0.0, f64::from_bits(1)] {
        assert_eq!(Time::clip(value).unwrap().number().to_bits(), 0);
    }
}

/// Dates at the range limits and before the epoch use astronomical years
/// and a non-negative remainder for the time within the day.
#[test]
fn era_boundaries() {
    assert_eq!(at(-271_821, 3, 20).as_millis(), -LIMIT);
    assert_eq!(at(275_760, 8, 13).as_millis(), LIMIT);
    assert_eq!(at(0, 0, 1).as_millis(), -62_167_219_200_000);
    assert_eq!(at(1970, 0, 1).as_millis(), 0);
    assert_eq!(
        Time::from_millis(-1).unwrap().components(),
        Components {
            year: 1969,
            month: 11,
            day: 31,
            weekday: 3,
            hour: 23,
            minute: 59,
            second: 59,
            millisecond: 999,
        }
    );
}

/// All 146,097 days of a Gregorian cycle across year zero round-trip,
/// including leap centuries and negative eras.
#[test]
fn whole_era() {
    let first = at(-200, 0, 1).as_millis();
    let initial_weekday = at(-200, 0, 1).components().weekday;
    for offset in 0..146_097u32 {
        let time = Time::from_millis(first + i64::from(offset) * 86_400_000).unwrap();
        let parts = time.components();
        assert_eq!(at(parts.year, parts.month, parts.day), time);
        assert_eq!(parts.weekday, (initial_weekday + offset) % 7);
        assert!(parts.month < 12 && (1..=31).contains(&parts.day));
    }
    for year in [-400, -4, 0, 4, 400, 2000] {
        assert_eq!(at(year, 1, 29).components().month, 1);
    }
    for year in [-100, -1, 1, 100, 1900] {
        assert_eq!(at(year, 1, 29), at(year, 2, 1));
    }
}

/// Components truncate separately, then balance before clipping. Two-digit
/// years have the legacy 1900 adjustment only in `MakeFullYear`.
#[test]
fn balancing() {
    assert_eq!(
        Time::make(1971.5, -12.5, 0.9, 25.5, -60.5, 1.8, -1000.9),
        Time::clip(0.0)
    );
    assert_eq!(
        Time::make(-271_821.0, 3.0, 19.0, 23.0, 60.0, 0.0, 0.0),
        Time::from_millis(-LIMIT)
    );
    assert_eq!(
        Time::make(275_760.0, 8.0, 13.0, 1.0, -60.0, 0.0, 0.0),
        Time::from_millis(LIMIT)
    );
    for (input, expected) in [(-0.5, 1900.0), (-1.1, -1.0), (99.5, 1999.0), (100.5, 100.0)] {
        assert_eq!(full_year(input), expected);
    }
    assert!(full_year(f64::INFINITY).is_nan());
    assert!(Time::make(f64::MAX, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0).is_none());
    assert!(Time::make(1970.0, f64::NAN, 1.0, 0.0, 0.0, 0.0, 0.0).is_none());
    assert!(Time::make(1970.0, 0.0, 1.0, f64::MAX, -f64::MAX, 0.0, 0.0).is_none());
}

/// `MakeDay` floors the exact month quotient before conversion to Number,
/// including when a huge month and year cancel.
#[test]
fn large_month() {
    assert_eq!(
        Time::make(
            -6_004_799_503_160_662.0,
            72_057_594_037_927_952.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0
        ),
        Some(at(0, 8, 1))
    );
    let large = 18_446_744_073_709_551_616.0;
    assert_eq!(
        Time::make(-large / 12.0, large, 1.0, 0.0, 0.0, 0.0, 0.0),
        Some(at(0, 4, 1))
    );
    assert_eq!(
        Time::make(large / 12.0, -large, 1.0, 0.0, 0.0, 0.0, 0.0),
        Some(at(0, 8, 1))
    );
}

/// Fixed offsets shift local fields after clipping. A valid UTC instant
/// may represent a civil time outside the UTC range.
#[test]
fn offset_at_boundaries() {
    let min = Time::from_millis(-LIMIT).unwrap().components_at(-1);
    assert_eq!(
        (min.year, min.month, min.day, min.hour, min.minute),
        (-271_821, 3, 19, 23, 59)
    );
    let max = Time::from_millis(LIMIT).unwrap().components_at(1439);
    assert_eq!(
        (max.year, max.month, max.day, max.hour, max.minute),
        (275_760, 8, 13, 23, 59)
    );
    for minutes in [i16::MIN, -1439, 0, 1439, i16::MAX] {
        let instant = Time::from_millis(-1).unwrap();
        assert_eq!(
            instant.components_at(minutes),
            Time::from_millis(-1 + i64::from(minutes) * 60_000)
                .unwrap()
                .components()
        );
    }
}

/// Second-resolution offsets preserve millisecond precision. Even the
/// largest representable offset cannot overflow the local day calculation.
#[test]
fn offset_seconds() {
    for millis in [-1, 0, 17, 86_399_999] {
        let time = Time::from_millis(millis).unwrap();
        for offset in [i32::MIN, -86_400, -3601, -1, 0, 1, 1234, 86_399, i32::MAX] {
            let shifted = millis + i64::from(offset) * 1000;
            assert_eq!(
                time.components_at_seconds(offset),
                Time::from_millis(shifted).unwrap().components()
            );
        }
    }
    let before = Time::from_millis(-LIMIT).unwrap().components_at_seconds(-1);
    assert_eq!(
        (before.year, before.day, before.hour, before.second),
        (-271_821, 19, 23, 59)
    );
    let after = Time::from_millis(LIMIT)
        .unwrap()
        .components_at_seconds(86_399);
    assert_eq!(
        (after.year, after.day, after.hour, after.second),
        (275_760, 13, 23, 59)
    );
}

/// Plain day values span the calendar representation without extending
/// `TimeClip`. Negative milliseconds always use the preceding civil day.
#[test]
fn wall_time_bounds() {
    let day = 86_400_000;
    let minimum = i64::from(i32::MIN) * day;
    let maximum = (i64::from(i32::MAX) + 1) * day - 1;
    for value in [i64::MIN, minimum - 1, maximum + 1, i64::MAX] {
        assert!(Moment::plain(value).is_none());
    }
    for value in [minimum, -LIMIT - 1, -1, 0, LIMIT + 1, maximum] {
        let Moment::Plain(local) = Moment::plain(value).unwrap() else {
            panic!()
        };
        assert_eq!(i64::from(local.date().epoch_days()), value.div_euclid(day));
        let c = local.components();
        let millis = (c.hour * 3600 + c.minute * 60 + c.second) * 1000 + c.millisecond;
        assert_eq!(i64::from(millis), value.rem_euclid(day));
        if !(-LIMIT..=LIMIT).contains(&value) {
            assert!(Time::from_millis(value).is_none());
        }
    }
}
