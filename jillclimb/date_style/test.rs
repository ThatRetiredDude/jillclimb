#![forbid(unsafe_code)]
#![cfg(test)]

use date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Mode, Month, Name, Options, Settings, Style,
    StyleConflict, TimeZone, ZoneName,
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

/// Only canonical named tokens from this exact data version can be
/// installed, and every supported name resolves to one of those tokens.
#[test]
fn canonical_tokens() {
    use time_zone::Zone;

    for token in 0..=u16::MAX {
        let saved = TimeZone::from_token(TimeZone::VERSION, token);
        let Some(zone) = Zone::from_token(Zone::VERSION, token) else {
            assert!(saved.is_none());
            continue;
        };
        let resolved = TimeZone::parse(&units(zone.name())).unwrap();
        let primary = zone.primary();
        assert_eq!(resolved.to_string(), primary.name());
        assert_eq!(saved, (zone == primary).then_some(resolved));
        assert_eq!(TimeZone::from_token(0, token), None);
        for instant in [-8_640_000_000_000_000, 0, 8_640_000_000_000_000] {
            assert!(resolved.offset_seconds(instant).unwrap().unsigned_abs() < 86_400);
        }
    }
}
