#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_canonical_tag::Error;
use jillclimb_date_style::Calendar;
use jillclimb_language_tag::LanguageTag;
use jillclimb_locale_data::{Week, direction, hour_cycles};

fn parse(raw: &[u16]) -> LanguageTag<'_> {
    LanguageTag::parse(raw, || Ok::<_, ()>(()))
        .unwrap()
        .unwrap()
}

/// The first-day option never changes the weekend. Region information
/// falls back independently and ignores malformed subdivisions.
#[test]
fn week_preferences() {
    for (text, first, weekend) in [
        ("en", 7, &[6, 7][..]),
        ("en-GB", 1, &[6, 7]),
        ("ar-EG", 6, &[5, 6]),
        ("fa-IR", 6, &[5]),
        ("en-IN", 7, &[7]),
        ("en-US-u-fw-fri-rg-afzzzz", 5, &[4, 5]),
        ("en-u-sd-gbsct", 1, &[6, 7]),
        ("en-US-u-rg-zzzzzz-sd-gbsct", 7, &[6, 7]),
        ("en-US-u-fw-nodan-rg-axabcdef", 7, &[6, 7]),
        ("zzzzz", 1, &[6, 7]),
    ] {
        let raw: Vec<_> = text.encode_utf16().collect();
        let week = Week::of(parse(&raw), || Ok::<_, ()>(())).unwrap();
        assert_eq!(week.first(), first, "{text}");
        assert_eq!(week.weekend(), weekend, "{text}");
    }
}

/// CLDR language-specific preferences precede regional defaults and
/// variants of a day-period pattern do not duplicate an hour cycle.
#[test]
fn hours() {
    for (text, expected) in [
        ("ja-JP", &["h23", "h11", "h12"][..]),
        ("fr-CA", &["h23", "h12"]),
        ("en-CA", &["h12", "h23"]),
        ("ar-EG", &["h12", "h23"]),
        ("en-GB-u-rg-uszzzz", &["h12", "h23"]),
        ("en-US-u-rg-aqzzzz", &["h12", "h23"]),
        ("es-419", &["h12", "h23"]),
        ("en-DK", &["h23"]),
        ("zzzzz-ZZ", &["h23"]),
    ] {
        let raw: Vec<_> = text.encode_utf16().collect();
        assert_eq!(
            hour_cycles(parse(&raw), || Ok::<_, ()>(())).unwrap(),
            expected,
            "{text}"
        );
    }
}

/// Explicit scripts, including unknown ones, take precedence over
/// language and regional defaults.
#[test]
fn directions() {
    for (text, expected) in [
        ("ar", Some("rtl")),
        ("he", Some("rtl")),
        ("az-IR", Some("rtl")),
        ("en-Adlm", Some("rtl")),
        ("ar-Latn", Some("ltr")),
        ("zh-TW", Some("ltr")),
        ("zzzzz", None),
        ("en-Zyyy", None),
        ("en-Brai", None),
        ("en-Zzzz", None),
    ] {
        let raw: Vec<_> = text.encode_utf16().collect();
        assert_eq!(
            direction(parse(&raw), || Ok::<_, ()>(())).unwrap(),
            expected,
            "{text}"
        );
    }
}

/// Each metadata operation must stop when the supplied meter refuses work.
#[test]
fn interrupted() {
    let raw: Vec<_> = "en-u-fw-sun-sd-gbsct".encode_utf16().collect();
    let tag = parse(&raw);
    assert!(matches!(direction(tag, || Err(())), Err(Error::Step(()))));
    assert!(matches!(hour_cycles(tag, || Err(())), Err(Error::Step(()))));
    assert!(matches!(Week::of(tag, || Err(())), Err(Error::Step(()))));
}

/// CLDR preferences are intersected with the available calendars. For a
/// region without a preference list the specification supplies Gregorian.
#[test]
fn calendar_availability() {
    for (text, preferences) in [
        ("ja-JP", &["gregory", "japanese"][..]),
        ("en", &["gregory"]),
        (
            "fa-IR",
            &[
                "persian",
                "gregory",
                "islamic",
                "islamic-civil",
                "islamic-tbla",
            ],
        ),
        ("th-TH", &["buddhist", "gregory"]),
        ("en-u-rg-twzzzz", &["gregory", "roc", "chinese"]),
        ("zzzzz-ZZ", &["gregory"]),
    ] {
        let raw: Vec<_> = text.encode_utf16().collect();
        let mut expected = Vec::new();
        for &name in preferences {
            let code: Vec<_> = name.encode_utf16().collect();
            if Calendar::parse(&code).is_some() {
                expected.push(name);
            }
        }
        assert!(expected.contains(&"gregory"));
        assert_eq!(
            jillclimb_locale_data::calendars(parse(&raw), || Ok::<_, ()>(())).unwrap(),
            expected
        );
    }
}
