//! `DisplayNames` through the same counting and writing passes as the VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_canonical_tag::Error;
use jillclimb_display_names::{Name, of};
use jillclimb_display_style::{Fallback, Kind, LanguageDisplay, Locale, Settings, Style};

const DIALECT: Kind = Kind::Language(LanguageDisplay::Dialect);
const STANDARD: Kind = Kind::Language(LanguageDisplay::Standard);

fn check(locale: Locale, kind: Kind, style: Style, code: &str, value: &str) {
    let settings = Settings {
        locale,
        kind,
        style,
        fallback: Fallback::Code,
    };
    let units: Vec<_> = code.encode_utf16().collect();
    let length = value.encode_utf16().count();
    let expected = Name::Text(length);
    assert_eq!(
        of::<()>(settings, &units, None, || Ok(())).unwrap(),
        expected,
        "{code}"
    );
    let mut output = vec![0xd800; length + 1];
    assert_eq!(
        of::<()>(settings, &units, Some(&mut output), || Ok(())).unwrap(),
        expected
    );
    assert_eq!(output.pop(), Some(0xd800));
    assert_eq!(String::from_utf16(&output).unwrap(), value);
    output.pop();
    assert_eq!(
        of::<()>(settings, &units, Some(&mut output), || Ok(())),
        Err(Error::Capacity)
    );
}

/// Dialect lookup consumes the matching script or region. Nested
/// qualifiers use brackets and the language ID is canonicalized first.
#[test]
fn language_names() {
    for (kind, style, code, text) in [
        (DIALECT, Style::Long, "iw", "Hebrew"),
        (DIALECT, Style::Long, "ckb", "Central Kurdish"),
        (DIALECT, Style::Long, "en-UK", "British English"),
        (DIALECT, Style::Narrow, "en-GB", "UK English"),
        (STANDARD, Style::Short, "en-GB", "English (UK)"),
        (
            DIALECT,
            Style::Long,
            "de-Latn-CH",
            "Swiss High German (Latin)",
        ),
        (
            DIALECT,
            Style::Long,
            "zh-Hans-MM",
            "Simplified Chinese (Myanmar [Burma])",
        ),
        (STANDARD, Style::Long, "zh-Hans", "Chinese (Simplified)"),
        (
            STANDARD,
            Style::Long,
            "de-1996-1901",
            "German (Traditional German orthography, German orthography of 1996)",
        ),
        (Kind::Script, Style::Long, "hANS", "Simplified Han"),
    ] {
        check(Locale::English, kind, style, code, text);
    }
}

/// Return English CLDR strings from the correct type and width.
#[test]
fn fields() {
    for (kind, style, code, text) in [
        (Kind::Region, Style::Long, "419", "Latin America"),
        (Kind::Region, Style::Long, "sT", "São Tomé & Príncipe"),
        (Kind::Region, Style::Narrow, "us", "US"),
        (Kind::Script, Style::Long, "latn", "Latin"),
        (Kind::Currency, Style::Short, "uSd", "US Dollar"),
        (Kind::Calendar, Style::Long, "GREGORY", "Gregorian Calendar"),
        (
            Kind::Calendar,
            Style::Short,
            "ethioaa",
            "Ethiopic Amete Alem Calendar",
        ),
        (Kind::DateTimeField, Style::Short, "weekOfYear", "wk."),
        (Kind::DateTimeField, Style::Narrow, "weekOfYear", "wk"),
        (
            Kind::DateTimeField,
            Style::Long,
            "timeZoneName",
            "time zone",
        ),
    ] {
        check(Locale::English, kind, style, code, text);
    }
}

/// Unknown valid codes obey fallback policy and retain canonical casing.
/// A long language ID is not truncated by the localized name table.
#[test]
fn fallback() {
    for (kind, raw, code) in [
        (DIALECT, "qq-LATN-Qx-UNKNW", "qq-Latn-QX-unknw"),
        (STANDARD, "IW-QX", "he-QX"),
        (Kind::Script, "qqXY", "Qqxy"),
        (Kind::Region, "Qx", "QX"),
        (Kind::Calendar, "Unknown-CAL", "unknown-cal"),
        (Kind::Currency, "qWx", "QWX"),
        (Kind::Currency, "xAd", "XAD"),
    ] {
        let input: Vec<_> = raw.encode_utf16().collect();
        for locale in [
            Locale::English,
            Locale::Arabic,
            Locale::Spanish,
            Locale::French,
        ] {
            check(locale, kind, Style::Long, raw, code);
            let settings = Settings {
                locale,
                kind,
                style: Style::Long,
                fallback: Fallback::None,
            };
            assert_eq!(
                of::<()>(settings, &input, Some(&mut []), || Ok(())).unwrap(),
                Name::Undefined
            );
        }
    }
    let mut variants: Vec<_> = (0..96).rev().map(|n| format!("VAR{n:03}")).collect();
    let input = format!("IW-{}", variants.join("-"));
    variants.reverse();
    let expected = format!("he-{}", variants.join("-").to_lowercase());
    check(Locale::English, DIALECT, Style::Long, &input, &expected);
    check(
        Locale::English,
        Kind::Calendar,
        Style::Long,
        &input[3..],
        &input[3..].to_lowercase(),
    );
}

/// Even with no fallback, malformed identifiers must throw `RangeError`.
#[test]
fn invalid() {
    for (kind, code) in [
        (DIALECT, "en--US"),
        (STANDARD, "de-1901-1901"),
        (DIALECT, "en-u-kn"),
        (STANDARD, "en-x-test"),
        (DIALECT, "en-a-abc"),
        (DIALECT, "root"),
        (Kind::Calendar, "extra_long"),
        (Kind::Calendar, "gregorian"),
        (Kind::Calendar, "ca"),
        (Kind::DateTimeField, "week"),
        (Kind::DateTimeField, "Year"),
        (Kind::DateTimeField, "dayperiod"),
        (Kind::Region, "UK1"),
        (Kind::Region, "Œé"),
        (Kind::Script, "Lat１"),
        (Kind::Currency, "ſek"),
    ] {
        let input: Vec<_> = code.encode_utf16().collect();
        for fallback in [Fallback::Code, Fallback::None] {
            let settings = Settings {
                locale: Locale::English,
                kind,
                style: Style::Long,
                fallback,
            };
            for bad in [input.as_slice(), &[], &[0xd800]] {
                assert_eq!(
                    of::<()>(settings, bad, None, || Ok(())).unwrap(),
                    Name::InvalidCode,
                    "{code}"
                );
            }
        }
    }
}

/// A failed meter stops either pass and preserves the exact error.
#[test]
fn interruption() {
    let raw: Vec<_> = "de-CH-1901".encode_utf16().collect();
    let settings = Settings {
        locale: Locale::English,
        kind: DIALECT,
        style: Style::Short,
        fallback: Fallback::Code,
    };
    let mut work = 0;
    let Name::Text(n) = of::<usize>(settings, &raw, None, || {
        work += 1;
        Ok(())
    })
    .unwrap() else {
        panic!("known German language");
    };
    let mut buf = vec![0; n];
    for stop in 1..=work {
        for output in [None, Some(buf.as_mut_slice())] {
            let mut count = 0;
            assert_eq!(
                of(settings, &raw, output, || {
                    count += 1;
                    if count == stop { Err(stop) } else { Ok(()) }
                }),
                Err(Error::Step(stop))
            );
        }
    }
}

/// A locale's separator, stand-alone names and inherited date field
/// widths apply to both the counting and the writing pass.
#[test]
fn translated_labels() {
    for (locale, kind, style, code, expected) in [
        (
            Locale::Arabic,
            STANDARD,
            Style::Long,
            "en-Latn-GB",
            "الإنجليزية (اللاتينية، المملكة المتحدة)",
        ),
        (
            Locale::French,
            DIALECT,
            Style::Long,
            "en-Latn-UK",
            "anglais britannique (latin)",
        ),
        (
            Locale::French,
            Kind::Script,
            Style::Long,
            "Hans",
            "sinogrammes simplifiés",
        ),
        (
            Locale::Spanish,
            Kind::Region,
            Style::Narrow,
            "419",
            "Latinoamérica",
        ),
        (
            Locale::Spanish,
            Kind::Calendar,
            Style::Long,
            "gregory",
            "calendario gregoriano",
        ),
        (
            Locale::Arabic,
            Kind::DateTimeField,
            Style::Short,
            "weekOfYear",
            "الأسبوع",
        ),
        (
            Locale::French,
            Kind::DateTimeField,
            Style::Narrow,
            "weekOfYear",
            "sem.",
        ),
        (
            Locale::Arabic,
            Kind::Currency,
            Style::Long,
            "uSd",
            "دولار أمريكي",
        ),
        (
            Locale::Spanish,
            Kind::Currency,
            Style::Short,
            "usD",
            "dólar estadounidense",
        ),
        (
            Locale::French,
            Kind::Currency,
            Style::Narrow,
            "Usd",
            "dollar des États-Unis",
        ),
    ] {
        check(locale, kind, style, code, expected);
    }
}

/// All locale, kind, style and fallback combinations have a unique snapshot
/// byte. Unused kind and locale codes cannot enter a restored service.
#[test]
fn snapshot_tokens() {
    let mut count = 0;
    for byte in 0..=u8::MAX {
        let settings = Settings::from_token(byte);
        assert_eq!(settings.is_some(), byte < 240 && byte & 7 != 7);
        if let Some(value) = settings {
            let styles = [Style::Long, Style::Short, Style::Narrow];
            assert_eq!(value.style, styles[usize::from(byte / 8 % 3)]);
            assert_eq!(value.token(), byte);
            count += 1;
        }
    }
    assert_eq!(count, 5 * 7 * 3 * 2);
}
