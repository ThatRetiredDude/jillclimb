//! Service matching on canonical primary languages and extended requests.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_intl_available::Available;
use jillclimb_plural_rules::Locale;

/// Regional and Unicode subtags must not hide an available language.
/// Matching a primary language must agree with matching the full tag.
#[test]
fn matching() {
    for service in [
        Available::Segmenter,
        Available::Collator,
        Available::DateTime,
        Available::Number,
        Available::Plural,
        Available::Display,
    ] {
        for (primary, supported) in [
            ("en", true),
            ("qaa", false),
            ("england", false),
            ("zzzzzzzz", false),
        ] {
            let mut language = [0; 8];
            language[..primary.len()].copy_from_slice(primary.as_bytes());
            assert_eq!(service.supports(language), supported);
            for tail in ["", "-GB", "-Latn-US", "-u-nu-arab-x-private"] {
                let tag: Vec<_> = format!("{primary}{tail}").encode_utf16().collect();
                assert_eq!(service.matches(&tag), supported);
            }
        }
    }
}

/// Display names have four primary languages. Filtering by language and
/// by complete spelling must agree, including uninstalled prefixes.
#[test]
fn display_names() {
    for (name, available) in [
        ("ar", true),
        ("en", true),
        ("es", true),
        ("fr", true),
        ("arn", false),
        ("de", false),
        ("frc", false),
    ] {
        let mut primary = [0; 8];
        primary[..name.len()].copy_from_slice(name.as_bytes());
        let units: Vec<_> = format!("{name}-Latn-001-u-hc-h12").encode_utf16().collect();
        assert_eq!(Available::Display.supports(primary), available);
        assert_eq!(Available::Display.matches(&units), available);
    }
}

/// Lookup resolves the longest complete matching prefix even for
/// unbounded extensions. Prefixes inside a subtag are never candidates.
#[test]
fn plural_names() {
    for (input, expected) in [
        ("pt-PT", Some("pt-PT")),
        ("pt-BR", Some("pt")),
        ("kok-Latn-IN", Some("kok-Latn")),
        ("ru", Some("ru")),
        ("england", None),
        ("qaa", None),
    ] {
        let mut tag: Vec<_> = input.encode_utf16().collect();
        for suffix in ["", "-u-nu-arab-x", &"-a".repeat(20_000)] {
            tag.extend(suffix.encode_utf16());
            assert_eq!(Available::Plural.matches(&tag), expected.is_some());
            let locale = jillclimb_intl_available::lookup(&tag, |candidate| {
                assert!(candidate.len() <= jillclimb_intl_available::NAME_WIDTH);
                Locale::lookup(candidate)
            });
            assert_eq!(locale.map(Locale::name), expected);
        }
    }
}

/// A renderer and its parent language must both be available. Extension
/// fallback never selects a more general locale over an exact prefix.
#[test]
fn number_names() {
    for &locale in jillclimb_number_locale::Locale::ALL {
        assert!(locale.name().len() <= jillclimb_intl_available::NAME_WIDTH);
        let name = format!("{}-u-nu-mathbold", locale.name());
        let request: Vec<_> = name.encode_utf16().collect();
        assert!(Available::Number.matches(&request));
        assert_eq!(
            jillclimb_intl_available::lookup(&request, jillclimb_number_locale::Locale::lookup),
            Some(locale)
        );
    }
}
