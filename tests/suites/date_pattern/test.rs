#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_date::{Moment, Time};
use jillclimb_date_pattern::Buffer;
use jillclimb_date_style::{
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
                // A labelled second without a following zone ends with
                // its own closing parenthesis, after the final field.
                if has(5) && !has(6) && has(7) && !has(10) {
                    assert!(!literal);
                    let (kind, text) = pattern.parts().last().unwrap().unwrap();
                    assert_eq!(kind, "literal");
                    assert_eq!(text, [u16::from(b')')]);
                } else {
                    assert!(literal);
                }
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

/// All available calendars resolve and render an English long date.
#[test]
fn calendar_epoch() {
    let cases = [
        (Calendar::Gregory, "January 1, 1970"),
        (Calendar::Iso, "1970 January 1"),
        (Calendar::Japanese, "January 1, 45 Shōwa"),
        (Calendar::Buddhist, "January 1, 2513 BE"),
        (Calendar::Roc, "January 1, 59 Minguo"),
        (Calendar::Coptic, "Kiahk 23, 1686 AM"),
        (Calendar::Ethiopic, "Tahsas 23, 1962 AM"),
        (Calendar::Ethioaa, "Tahsas 23, 7462 AA"),
        (Calendar::Indian, "Pausa 11, 1891 Śaka"),
        (Calendar::Persian, "Dey 11, 1348 AP"),
        (Calendar::Hebrew, "23 Tevet 5730"),
        (Calendar::IslamicCivil, "Shawwal 22, 1389 AH"),
        (Calendar::IslamicTbla, "Shawwal 23, 1389 AH"),
        (Calendar::UmAlQura, "Shawwal 22, 1389 AH"),
        (Calendar::Chinese, "Eleventh Month 24, 1969(ji-you)"),
        (Calendar::Dangi, "Eleventh Month 24, 1969(ji-you)"),
    ];
    assert_eq!(cases.len(), Calendar::ALL.len());
    for (calendar, expected) in cases {
        assert!(calendar.name().len() <= jillclimb_date_style::CALENDAR_UNITS);
        let settings = Settings {
            calendar,
            date_style: Some(Style::Long),
            ..Settings::default()
        };
        assert_eq!(render(0, settings, Mode::Constructor), expected);
    }
}

/// Complete patterns, including lunar years, carry the local date past
/// either clipped UTC endpoint and keep every part nonempty and intact.
#[test]
fn clipped_calendar_patterns() {
    let mut buffer = Buffer::new();
    for &calendar in Calendar::ALL {
        for (zone, time) in [
            ("-23:59", -8_640_000_000_000_000),
            ("+23:59", 8_640_000_000_000_000),
            ("UTC", -62_167_219_200_000),
            ("UTC", 1_679_443_200_000),
        ] {
            for month in [
                Month::Long,
                Month::Short,
                Month::Narrow,
                Month::Numeric,
                Month::Two,
            ] {
                let settings = Settings {
                    calendar,
                    time_zone: TimeZone::parse(&zone.encode_utf16().collect::<Vec<_>>()).unwrap(),
                    numbering_system: NumberingSystem::Mathbold,
                    fields: Fields {
                        weekday: Some(Name::Long),
                        era: Some(Name::Long),
                        year: Some(Digits::Numeric),
                        month: Some(month),
                        day: Some(Digits::Numeric),
                        hour: Some(Digits::Numeric),
                        minute: Some(Digits::Numeric),
                        second: Some(Digits::Numeric),
                        fraction: Some(Fraction::Three),
                        day_period: Some(Name::Long),
                        zone_name: Some(ZoneName::Long),
                    },
                    ..Settings::default()
                };
                let options = Options::resolve(settings, Mode::Both).unwrap();
                let pattern = buffer
                    .render(Time::from_millis(time).unwrap(), options)
                    .unwrap();
                let mut joined = String::new();
                let mut literal = false;
                for part in pattern.parts() {
                    let (kind, text) = part.unwrap();
                    assert_eq!(kind == "literal", literal);
                    literal = !literal;
                    assert!(!text.is_empty());
                    joined.push_str(&String::from_utf16(text).unwrap());
                }
                assert_eq!(joined, String::from_utf16(pattern.units()).unwrap());
            }
        }
    }
}

/// A wall time keeps even a skipped civil date and a reference date
/// before or after `TimeClip`. It has no time-zone offset or name.
#[test]
fn plain_dates() {
    let settings = Settings {
        time_zone: TimeZone::parse(&b"Pacific/Apia".map(u16::from)).unwrap(),
        calendar: Calendar::Iso,
        fields: Fields {
            era: Some(Name::Short),
            zone_name: Some(ZoneName::Long),
            ..Fields::default()
        },
        ..Settings::default()
    };
    let options = Options::resolve(settings, Mode::Date).unwrap();
    let mut buffer = Buffer::new();
    for (millis, expected) in [
        (1_325_203_200_000, "2011-12-30 AD"),
        (-8_640_000_000_000_000 - 19 * 86_400_000, "271822-04-01 BC"),
        (8_640_000_000_000_000 + 17 * 86_400_000, "275760-09-30 AD"),
    ] {
        let pattern = buffer
            .render(Moment::plain(millis).unwrap(), options)
            .unwrap();
        assert_eq!(String::from_utf16(pattern.units()).unwrap(), expected);
    }
}

/// Hong Kong Observatory conversion tables place 1987's leap month
/// before ordinary month seven and start the 2027 lunar year on February 6.
#[test]
fn recorded_chinese_dates() {
    let settings = Settings {
        calendar: Calendar::Chinese,
        ..Settings::default()
    };
    assert_eq!(render(558_748_800_000, settings, Mode::Date), "7/24/1987");
    assert_eq!(render(1_804_118_400_000, settings, Mode::Date), "1/27/2027");
}

/// A yearless interval can share its month. With zone labels it must
/// retain each endpoint across the spring transition in New York.
#[test]
fn yearless_interval_across_zone_change() {
    let mut settings = Settings {
        time_zone: TimeZone::parse(&b"America/New_York".map(u16::from)).unwrap(),
        fields: Fields {
            month: Some(Month::Short),
            day: Some(Digits::Numeric),
            ..Fields::default()
        },
        ..Settings::default()
    };
    let mut left = Buffer::default();
    let mut right = Buffer::default();
    // Noon UTC on March 9 and 10, 2024.
    let a = Time::from_millis(1_709_985_600_000).unwrap();
    let b = Time::from_millis(1_710_072_000_000).unwrap();
    for (zone, from, to, varying) in [
        (None, "Mar 9", "Mar 10", 2..3),
        (Some(ZoneName::Short), "Mar 9 EST", "Mar 10 EDT", 0..5),
    ] {
        settings.fields.zone_name = zone;
        let options = Options::resolve(settings, Mode::Constructor).unwrap();
        let start = left.render(a, options).unwrap();
        let end = right.render(b, options).unwrap();
        assert_eq!(String::from_utf16(start.units()).unwrap(), from);
        assert_eq!(String::from_utf16(end.units()).unwrap(), to);
        assert!(!start.same_fields(end, options));
        assert_eq!(start.varying(end, options), varying);
        assert_eq!(end.varying(start, options), varying);
    }
}

/// A year is shareable only if its text also agrees. Independently
/// rendered endpoints can use different digits for the same year.
#[test]
fn interval_preserves_each_endpoints_digits() {
    let mut settings = Settings {
        fields: Fields {
            year: Some(Digits::Numeric),
            month: Some(Month::Short),
            day: Some(Digits::Numeric),
            ..Fields::default()
        },
        ..Settings::default()
    };
    let options = Options::resolve(settings, Mode::Constructor).unwrap();
    let mut left = Buffer::default();
    let mut right = Buffer::default();
    let start = left.render(Time::from_millis(0).unwrap(), options).unwrap();
    assert_eq!(String::from_utf16(start.units()).unwrap(), "Jan 1, 1970");
    for (system, text, varying) in [
        (NumberingSystem::Latn, "Jan 2, 1970", 2..3),
        (NumberingSystem::Mathbold, "Jan 𝟐, 𝟏𝟗𝟕𝟎", 0..5),
    ] {
        settings.numbering_system = system;
        let other = Options::resolve(settings, Mode::Constructor).unwrap();
        let end = right
            .render(Time::from_millis(86_400_000).unwrap(), other)
            .unwrap();
        assert_eq!(String::from_utf16(end.units()).unwrap(), text);
        assert_eq!(start.varying(end, options), varying);
        assert_eq!(end.varying(start, other), varying);
    }
}

/// Day order, clock, day period and calendar labels come from the same
/// language as the requested service, including Korean date suffixes.
#[test]
fn regional_date_and_time() {
    use jillclimb_date_style::Language;
    for (language, hour_cycle, date, full) in [
        (
            Language::Hindi,
            HourCycle::H12,
            "1/1/1970",
            "गुरुवार, 1 जनवरी 1970 को 12:00 am बजे",
        ),
        (
            Language::Italian,
            HourCycle::H23,
            "01/01/1970",
            "giovedì 1 gennaio 1970 alle ore 00:00",
        ),
        (
            Language::Korean,
            HourCycle::H12,
            "1970. 1. 1.",
            "1970년 1월 1일 목요일 오전 12:00",
        ),
    ] {
        let mut settings = Settings {
            language,
            hour_cycle,
            ..Settings::default()
        };
        assert_eq!(render(0, settings, Mode::Constructor), date);
        if language == Language::Korean {
            settings.date_style = Some(Style::Medium);
            assert_eq!(render(0, settings, Mode::Constructor), date);
        }
        settings.date_style = Some(Style::Full);
        settings.time_style = Some(Style::Short);
        assert_eq!(render(0, settings, Mode::Constructor), full);
    }
}

/// Partial dates retain Korean field suffixes. Without a minute, each
/// language labels the second, as in V8 and `JavaScriptCore` at UTC epoch.
#[test]
fn regional_partial_fields() {
    use jillclimb_date_style::Language;
    for (fields, expected) in [
        (
            Fields {
                era: Some(Name::Short),
                year: Some(Digits::Numeric),
                ..Fields::default()
            },
            "AD 1970년",
        ),
        (
            Fields {
                month: Some(Month::Numeric),
                ..Fields::default()
            },
            "1월",
        ),
        (
            Fields {
                day: Some(Digits::Numeric),
                ..Fields::default()
            },
            "1일",
        ),
        (
            Fields {
                weekday: Some(Name::Short),
                ..Fields::default()
            },
            "목",
        ),
    ] {
        let settings = Settings {
            language: Language::Korean,
            fields,
            ..Settings::default()
        };
        assert_eq!(render(0, settings, Mode::Constructor), expected);
    }
    for (language, hour_cycle, expected) in [
        (Language::Korean, HourCycle::H12, "오전 12시 (초: 0)"),
        (Language::Korean, HourCycle::H23, "0시 (초: 0)"),
        (Language::Italian, HourCycle::H23, "0 (secondo: 0)"),
        (Language::Hindi, HourCycle::H12, "12 am (सेकंड: 0)"),
    ] {
        let settings = Settings {
            language,
            hour_cycle,
            fields: Fields {
                hour: Some(Digits::Numeric),
                second: Some(Digits::Numeric),
                ..Fields::default()
            },
            ..Settings::default()
        };
        assert_eq!(render(0, settings, Mode::Constructor), expected);
    }
}
