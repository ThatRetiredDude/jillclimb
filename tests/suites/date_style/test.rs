#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Mode, Month, Name, Options, Plain, Settings,
    Style, StyleConflict, TimeZone, ZoneName,
};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Requested era and zone name do not suppress default components. Methods
/// restricted to dates or times still accept individual fields of either kind.
#[test]
fn defaults() {
    let mut settings = Settings::default();
    settings.fields.era = Some(Name::Long);
    settings.fields.zone_name = Some(ZoneName::Short);
    for (mode, with_date, with_time) in [
        (Mode::Constructor, true, false),
        (Mode::Both, true, true),
        (Mode::Time, false, true),
        (Mode::Date, true, false),
    ] {
        let options = Options::resolve(settings, mode).unwrap();
        let f = options.fields();
        assert_eq!(f.year.is_some(), with_date);
        assert_eq!(f.hour.is_some(), with_time);
        assert_eq!(f.era, Some(Name::Long));
        assert_eq!(f.zone_name, Some(ZoneName::Short));
        assert_eq!(options.settings().fields, f);
    }
    settings.fields.hour = Some(Digits::Numeric);
    let f = Options::resolve(settings, Mode::Date).unwrap().fields();
    assert!(f.day.is_some() && f.hour.is_some() && f.minute.is_none());
    assert!(
        Options::resolve(settings, Mode::Both)
            .unwrap()
            .fields()
            .year
            .is_none()
    );
    settings.calendar = Calendar::Iso;
    settings.hour_cycle = HourCycle::H24;
    let f = Options::resolve(settings, Mode::Date).unwrap().fields();
    assert_eq!(f.month, Some(Month::Two));
    assert_eq!(f.hour, Some(Digits::Two));
    assert!(size_of::<Options>() <= 24);
}

/// Style combinations are restricted by the caller and never leak expanded
/// fields into resolved options.
#[test]
fn styles() {
    let mut settings = Settings {
        date_style: Some(Style::Full),
        time_style: Some(Style::Long),
        ..Settings::default()
    };
    for mode in [Mode::Date, Mode::Time] {
        assert_eq!(Options::resolve(settings, mode), Err(StyleConflict));
    }
    let options = Options::resolve(settings, Mode::Constructor).unwrap();
    assert_eq!(options.settings().fields, Fields::default());
    assert_eq!(options.fields().weekday, Some(Name::Long));
    assert_eq!(options.fields().zone_name, Some(ZoneName::Short));
    settings.fields.era = Some(Name::Narrow);
    assert_eq!(Options::resolve(settings, Mode::Both), Err(StyleConflict));
}

/// Offset identifiers reject sub-minute precision and canonicalize sign,
/// separators and negative zero while keeping UTC distinct.
#[test]
fn offsets() {
    for (input, minutes, canonical) in [
        ("-00", 0, "+00:00"),
        ("+0130", 90, "+01:30"),
        ("-23:59", -1439, "-23:59"),
        ("+23", 1380, "+23:00"),
    ] {
        let offset = TimeZone::parse_offset(&units(input)).unwrap();
        assert_eq!(offset.offset_minutes(), minutes);
        let zone = TimeZone::parse(&units(input)).unwrap();
        assert_eq!(TimeZone::from_minutes(minutes), Some(zone));
        assert_eq!(zone.to_string(), canonical);
        assert_ne!(zone, TimeZone::UTC);
    }
    for invalid in [
        "+24",
        "-12:60",
        "+01:02:00",
        "12:34",
        "-0",
        "UTC",
        "−01:02",
        "+a0",
        "+01:02\0",
    ] {
        assert!(TimeZone::parse_offset(&units(invalid)).is_none());
    }
    assert_eq!(TimeZone::UTC.to_string(), "UTC");
}

/// Width and precision selection is case-sensitive, bounded and rejects
/// invalid options before converting non-integral values.
#[test]
fn option_values() {
    assert_eq!(Month::parse(&units("long")), Some(Month::Long));
    assert_eq!(Name::parse(&units("Long")), None);
    assert_eq!(Name::parse(&units("numeric")), None);
    assert_eq!(Digits::parse(&units("2-digit")), Some(Digits::Two));
    assert_eq!(HourCycle::parse(&units("h24")), Some(HourCycle::H24));
    for n in [0.99, 3.1, f64::NAN, f64::INFINITY] {
        assert_eq!(Fraction::from_number(n), None);
    }
    assert_eq!(Fraction::from_number(1.8), Some(Fraction::One));
    assert_eq!(Fraction::from_number(3.0), Some(Fraction::Three));
}

/// Available identifiers round-trip through case correction and the versioned
/// token codec. Links retain distinct names and follow their primary's history.
#[test]
fn available_identifiers() {
    use jillclimb_time_zone::Zone;

    for token in 0..=u16::MAX {
        let saved = TimeZone::from_token(TimeZone::VERSION, token);
        let Some(zone) = Zone::from_token(Zone::VERSION, token) else {
            assert!(saved.is_none());
            continue;
        };
        let resolved = TimeZone::parse(&units(&zone.name().to_ascii_lowercase())).unwrap();
        let primary = TimeZone::parse(&units(zone.primary().name())).unwrap();
        assert_eq!(resolved.to_string(), zone.name());
        assert_eq!(saved, Some(resolved));
        assert_eq!(resolved.is_utc(), primary == TimeZone::UTC);
        assert_eq!(TimeZone::from_token(0, token), None);
        for instant in [-8_640_000_000_000_000, 0, 8_640_000_000_000_000] {
            let actual = resolved.offset_seconds(instant).unwrap();
            assert!(actual.unsigned_abs() < 86_400);
            assert_eq!(Some(actual), primary.offset_seconds(instant));
        }
    }
}

/// A plain pattern must inherit a relevant explicit component if any were
/// supplied. Era and zone labels alone leave all default patterns available.
#[test]
fn temporal_components() {
    for mask in 0..512 {
        let fields = Fields {
            weekday: (mask & 1 != 0).then_some(Name::Long),
            year: (mask & 2 != 0).then_some(Digits::Numeric),
            month: (mask & 4 != 0).then_some(Month::Long),
            day: (mask & 8 != 0).then_some(Digits::Numeric),
            day_period: (mask & 16 != 0).then_some(Name::Short),
            hour: (mask & 32 != 0).then_some(Digits::Numeric),
            minute: (mask & 64 != 0).then_some(Digits::Numeric),
            second: (mask & 128 != 0).then_some(Digits::Numeric),
            fraction: (mask & 256 != 0).then_some(Fraction::Three),
            era: Some(Name::Narrow),
            zone_name: Some(ZoneName::Long),
        };
        let settings = Settings {
            fields,
            ..Settings::default()
        };
        let options = Options::resolve(settings, Mode::Constructor).unwrap();
        assert_eq!(options.constructor_request(), Some(settings));
        let instant = options.instant(None).fields();
        assert_eq!(instant.zone_name, fields.zone_name);
        for (kind, allowed, era) in [
            (Plain::Date, 15, true),
            (Plain::Time, 496, false),
            (Plain::DateTime, 511, true),
            (Plain::YearMonth, 6, true),
            (Plain::MonthDay, 12, false),
        ] {
            let selected = options.plain(kind);
            if mask != 0 && mask & allowed == 0 {
                assert!(selected.is_none());
                continue;
            }
            let fields = selected.unwrap().fields();
            let actual = i32::from(fields.weekday.is_some())
                | (i32::from(fields.year.is_some()) << 1)
                | (i32::from(fields.month.is_some()) << 2)
                | (i32::from(fields.day.is_some()) << 3)
                | (i32::from(fields.day_period.is_some()) << 4)
                | (i32::from(fields.hour.is_some()) << 5)
                | (i32::from(fields.minute.is_some()) << 6)
                | (i32::from(fields.second.is_some()) << 7)
                | (i32::from(fields.fraction.is_some()) << 8);
            let mut expected = if mask == 0 { 238 } else { mask };
            if expected & 64 != 0 && expected & 256 != 0 {
                // A minute followed by a fraction renders as mm:ss.SSS.
                expected |= 128;
            }
            assert_eq!(actual, expected & allowed);
            assert_eq!(fields.era.is_some(), era);
            assert!(fields.zone_name.is_none());
        }
    }
}
