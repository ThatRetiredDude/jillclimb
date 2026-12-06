#![forbid(unsafe_code)]
#![cfg(test)]

use date::Time;
use date_pattern::Buffer;
use date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Mode, Month, Name, NumberingSystem, Options,
    Settings, Style, TimeZone, ZoneName,
};

fn render(time: i64, settings: Settings, mode: Mode) -> String {
    let mut buffer = Buffer::new();
    let result = buffer
        .render(
            Time::from_millis(time).unwrap(),
            Options::resolve(settings, mode).unwrap(),
        )
        .unwrap();
    String::from_utf16(result.units()).unwrap()
}

/// The default English pattern follows the requested date/time modes.
/// The four hour cycles preserve their distinct conventions at midnight.
#[test]
fn defaults_and_hour_cycles() {
    let settings = Settings::default();
    assert_eq!(render(-1, settings, Mode::Constructor), "12/31/1969");
    assert_eq!(render(0, settings, Mode::Both), "1/1/1970, 12:00:00 AM");
    for (hour_cycle, text) in [
        (HourCycle::H11, "0:00:00 AM"),
        (HourCycle::H12, "12:00:00 AM"),
        (HourCycle::H23, "00:00:00"),
        (HourCycle::H24, "24:00:00"),
    ] {
        assert_eq!(
            render(
                0,
                Settings {
                    hour_cycle,
                    ..settings
                },
                Mode::Time
            ),
            text
        );
    }
    assert_eq!(
        render(
            0,
            Settings {
                calendar: Calendar::Iso,
                ..settings
            },
            Mode::Date
        ),
        "1970-01-01"
    );
}

/// Named styles select a complete pattern, while fixed offsets may shift
/// the local date across midnight or past either clipped UTC endpoint.
#[test]
fn styles_and_fixed_offset() {
    let mut settings = Settings {
        date_style: Some(Style::Full),
        time_style: Some(Style::Long),
        ..Settings::default()
    };
    assert_eq!(
        render(0, settings, Mode::Constructor),
        "Thursday, January 1, 1970 at 12:00:00 AM UTC"
    );
    settings.time_zone = TimeZone::parse(&b"-0430".map(u16::from)).unwrap();
    assert_eq!(
        render(0, settings, Mode::Constructor),
        "Wednesday, December 31, 1969 at 7:30:00 PM GMT-4:30"
    );
    settings.date_style = Some(Style::Short);
    settings.time_style = Some(Style::Short);
    assert_eq!(
        render(-8_640_000_000_000_000, settings, Mode::Constructor),
        "4/19/22, 7:30 PM"
    );
}

/// Fractional seconds are truncated, never rounded or left unpadded.
#[test]
fn fraction() {
    for (fraction, expected) in [
        (Fraction::One, "0.0"),
        (Fraction::Two, "0.09"),
        (Fraction::Three, "0.099"),
    ] {
        let settings = Settings {
            fields: Fields {
                second: Some(Digits::Numeric),
                fraction: Some(fraction),
                ..Fields::default()
            },
            ..Settings::default()
        };
        assert_eq!(render(99, settings, Mode::Constructor), expected);
    }
}

/// Every subset of the eleven fields fits the bounded scratch space, and
/// concatenated, nonempty parts reproduce exactly the formatted value.
#[test]
fn all_component_subsets() {
    let mut buffer = Buffer::new();
    for mask in 0..2048 {
        let has = |bit| (mask & (1 << bit)) != 0;
        let settings = Settings {
            fields: Fields {
                weekday: has(0).then_some(Name::Long),
                era: has(1).then_some(Name::Long),
                year: has(2).then_some(Digits::Numeric),
                month: has(3).then_some(Month::Long),
                day: has(4).then_some(Digits::Numeric),
                hour: has(5).then_some(Digits::Numeric),
                minute: has(6).then_some(Digits::Numeric),
                second: has(7).then_some(Digits::Numeric),
                fraction: has(8).then_some(Fraction::Three),
                day_period: has(9).then_some(Name::Long),
                zone_name: has(10).then_some(ZoneName::Long),
            },
            ..Settings::default()
        };
        for numbering_system in [NumberingSystem::Latn, NumberingSystem::Mathbold] {
            let options = Options::resolve(
                Settings {
                    numbering_system,
                    ..settings
                },
                Mode::Both,
            )
            .unwrap();
            for value in [-8_640_000_000_000_000, -1, 0, 8_640_000_000_000_000] {
                let pattern = buffer
                    .render(Time::from_millis(value).unwrap(), options)
                    .unwrap();
                let mut joined = Vec::new();
                let mut literal = false;
                for part in pattern.parts() {
                    let (kind, text) = part.unwrap();
                    assert!(!text.is_empty());
                    assert_eq!(kind == "literal", literal);
                    literal = !literal;
                    joined.extend_from_slice(text);
                }
                assert!(literal);
                assert_eq!(joined, pattern.units());
            }
        }
    }
}

/// Historical offsets preserve sub-minute precision in both the local
/// fields and the zone label, even on the opposite side of midnight.
#[test]
fn historical_seconds() {
    for (name, width, expected) in [
        (
            "US/Eastern",
            ZoneName::LongOffset,
            "12/31/1799, 19:03:58 GMT-04:56:02",
        ),
        (
            "Asia/Katmandu",
            ZoneName::ShortOffset,
            "1/1/1800, 05:41:16 GMT+5:41:16",
        ),
        (
            "Europe/Paris",
            ZoneName::ShortOffset,
            "1/1/1800, 00:09:21 GMT+0:09:21",
        ),
    ] {
        let settings = Settings {
            hour_cycle: HourCycle::H23,
            time_zone: TimeZone::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap(),
            fields: Fields {
                zone_name: Some(width),
                ..Fields::default()
            },
            ..Settings::default()
        };
        assert_eq!(render(-5_364_662_400_000, settings, Mode::Both), expected);
    }
}

/// A full-day transition applies exactly at the first instant after the
/// skipped local date. Neither instant is clipped after applying its offset.
#[test]
fn skipped_date() {
    let settings = Settings {
        time_zone: TimeZone::parse(&b"Pacific/Apia".map(u16::from)).unwrap(),
        calendar: Calendar::Iso,
        ..Settings::default()
    };
    assert_eq!(
        render(1_325_239_199_999, settings, Mode::Date),
        "2011-12-29"
    );
    assert_eq!(
        render(1_325_239_200_000, settings, Mode::Date),
        "2011-12-31"
    );
}
