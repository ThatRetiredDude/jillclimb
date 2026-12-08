#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error as StdError;
use std::io;

use jillclimb_canonical_tag::{Error, Likely, Overrides, canonicalize, is_canonical};
use jillclimb_language_tag::{Keyword, LanguageField, LanguageTag};

const STEP: fn() -> Result<(), Infallible> = || Ok(());

fn parse(input: &[u16]) -> LanguageTag<'_> {
    LanguageTag::parse(input, STEP).unwrap().unwrap()
}

fn run(text: &str) -> String {
    let units: Vec<_> = text.encode_utf16().collect();
    let tag = parse(&units);
    let n = canonicalize(tag, None, STEP).unwrap();
    let mut buffer = vec![0; n];
    assert_eq!(canonicalize(tag, Some(&mut buffer), STEP), Ok(n));
    String::from_utf16(&buffer).unwrap()
}

fn check(pairs: &[(&str, &str)]) {
    for &(source, expected) in pairs {
        assert_eq!(run(source), expected, "{source}");
        let input: Vec<_> = source.encode_utf16().collect();
        let language = jillclimb_canonical_tag::language(parse(&input), STEP).unwrap();
        assert_eq!(
            language.split(|byte| *byte == 0).next().unwrap(),
            expected.split('-').next().unwrap().as_bytes()
        );
        assert_eq!(is_canonical(&input, STEP), Ok(source == expected));
        let output: Vec<_> = expected.encode_utf16().collect();
        assert_eq!(is_canonical(&output, STEP), Ok(true));
        assert_eq!(
            run(expected),
            expected,
            "{source} should have a stable canonical form"
        );
    }
}

/// More specific aliases take precedence and optional replacement fields
/// do not overwrite explicitly supplied unrelated fields.
#[test]
fn aliases() {
    check(&[
        ("eng-u-nu-latn", "en-u-nu-latn"),
        ("tur", "tr"),
        ("azj", "az"),
        ("lit", "lt"),
        ("EN-lAtN-us", "en-Latn-US"),
        ("sh", "sr-Latn"),
        ("sh-CYRL-rs", "sr-Cyrl-RS"),
        ("iw-Qaai-BU", "he-Zinh-MM"),
        ("drw", "fa-AF"),
        ("drw-us", "fa-US"),
        ("sgn-Latn-GB", "bfi-Latn"),
        ("sgn-UK", "bfi"),
        ("und-aaland", "und-AX"),
        ("en-US-aaland", "en-US"),
        ("hy-arevela-arevmda", "hyw"),
        ("aa-saaho", "ssy"),
        ("ja-Latn-heploc-fonipa-hepburn", "ja-Latn-alalc97-fonipa"),
        ("ja-alalc97-heploc", "ja-alalc97"),
        ("el-polytoni", "el-polyton"),
        ("zh-hakka", "hak"),
        ("en-hakka", "en"),
        ("zz-Zzzz-000-unknown", "zz-Zzzz-000-unknown"),
    ]);
}

/// Split territories consult language and script. A script-specific
/// likely territory outside the choices falls back to the first candidate.
#[test]
fn territories() {
    check(&[
        ("hy-SU", "hy-AM"),
        ("hy-810", "hy-AM"),
        ("und-Armn-SU", "und-Armn-AM"),
        ("az-SU", "az-AZ"),
        ("az-Arab-SU", "az-Arab-RU"),
        ("en-SU", "en-RU"),
        ("sk-200", "sk-SK"),
    ]);
}

/// Sort variants, singleton extensions, attributes and fields. Preserve
/// private use verbatim apart from case, including apparent singletons.
#[test]
fn ordering() {
    check(&[
        ("en-Scouse-FOniPA", "en-fonipa-scouse"),
        ("en-z-ab-y-CD-1-XY-x-U-abc", "en-1-xy-y-cd-z-ab-x-u-abc"),
        (
            "en-u-ATTR-attr-aaa-nu-THAI-nu-latn",
            "en-u-aaa-attr-nu-thai",
        ),
        ("en-u-kn-TRUE-ca-latn-kn-false", "en-u-ca-latn-kn"),
        ("en-u-attr-ATTR", "en-u-attr"),
        ("en-u-kn-true-abc", "en-u-kn-true-abc"),
        ("en-t-b0-zon-b0-abc-a0-true", "en-t-a0-true-b0-abc-b0-zon"),
        ("en-t-m0-names-m0-names", "en-t-m0-prprname-m0-prprname"),
        (
            "en-u-aa-t-ZH-Hans-CN-h0-hybrid",
            "en-t-zh-hans-cn-h0-hybrid-u-aa",
        ),
        ("en-x-B-a-XY-a", "en-x-b-a-xy-a"),
    ]);
}

/// Transform language IDs and typed values follow CLDR alias data.
#[test]
fn fields() {
    check(&[
        ("en-t-iw-Qaai-bu", "en-t-he-zinh-mm"),
        ("de-t-sh-hepburn-heploc", "de-t-sr-latn-alalc97"),
        (
            "en-t-m0-beta-metsehaf-d0-name",
            "en-t-d0-charname-m0-betamets",
        ),
        (
            "en-u-ms-imperial-ca-islamicc",
            "en-u-ca-islamic-civil-ms-uksystem",
        ),
        ("en-u-ca-ethiopic-amete-alem", "en-u-ca-ethioaa"),
        ("en-u-sd-lud-rg-fi01", "en-u-rg-axzzzz-sd-lucl"),
        ("en-u-tz-cuba", "en-u-tz-cuhav"),
        ("en-u-kn-YES-kc-true", "en-u-kc-kn"),
    ]);
}

/// Both passes stop at any failed debit, and resuming with a fresh
/// unpublished buffer must return the complete exact-sized result.
#[test]
fn interruptions() {
    let source = "hy-SU-fonipa-u-kn-true-t-iw-m0-names-m0-names-x-abc";
    let units: Vec<_> = source.encode_utf16().collect();
    let tag = parse(&units);
    let mut visits = 0;
    let n = canonicalize(tag, None, || {
        visits += 1;
        Ok::<(), Infallible>(())
    })
    .unwrap();
    let mut output = vec![0xffff; n + 1];
    for stop in 0..=visits {
        let mut remaining = stop;
        let callback = move || {
            if remaining == 0 {
                return Err(stop);
            }
            remaining -= 1;
            Ok(())
        };
        let expected = if stop < visits {
            Err(Error::Step(stop))
        } else {
            Ok(n)
        };
        assert_eq!(canonicalize(tag, None, callback), expected);
        assert_eq!(canonicalize(tag, Some(&mut output), callback), expected);
    }
    assert_eq!(output[n], 0xffff);
    assert_eq!(String::from_utf16(&output[..n]).unwrap(), run(source));
    for cap in 0..n {
        assert_eq!(
            canonicalize(tag, Some(&mut output[..cap]), STEP),
            Err(Error::Capacity)
        );
    }
}

/// Locale work failures do not display an embedder's payload. Only
/// an interrupted operation carries a typed source.
#[test]
fn error_diagnostics() {
    let units = [u16::from(b'i'), u16::from(b'w')];
    let tag = parse(&units);
    let error = canonicalize(tag, None, || Err(io::Error::other("private"))).unwrap_err();
    assert_eq!(error.to_string(), "locale processing interrupted");
    assert!(error.source().unwrap().is::<io::Error>());

    let short = canonicalize(tag, Some(&mut [0]), STEP).unwrap_err();
    assert_eq!(short, Error::Capacity);
    assert!(short.to_string().contains("buffer"));
    assert!(short.source().is_none());
    let overflow = Error::<Infallible>::Overflow;
    assert!(overflow.to_string().contains("representation"));
    assert!(overflow.source().is_none());
}

/// Long field comparisons remain metered independently of the finite
/// sizes of alias-table keys and replacement values.
#[test]
fn long_values() {
    let suffix = "-abcd".repeat(40);
    let source = format!("en-t-b0{suffix}-bbb-b0{suffix}-aaa-u-ca{suffix}");
    let expected = format!("en-t-b0{suffix}-aaa-b0{suffix}-bbb-u-ca{suffix}");
    assert_eq!(run(&source), expected);
}

/// Annex C canonicalizes BCP 47 input directly. Conversion of a legacy
/// CLDR POSIX locale is a separate operation. Type aliases are key-specific.
#[test]
fn unfamiliar_fields() {
    check(&[
        ("en-US-POSIX", "en-US-posix"),
        ("en-u-aa-YES", "en-u-aa-yes"),
        ("en-u-ca-yes-kn-yes", "en-u-ca-yes-kn"),
        ("en-t-m0-names-m0-native", "en-t-m0-native-m0-prprname"),
    ]);
}

/// Add and remove likely subtags using specific matches, retaining variants
/// and extensions and preferring region when the script is inferable.
#[test]
fn likely_subtags() {
    for (input, max, min) in [
        ("en-Zzzz-ZZ", "en-Latn-US", "en"),
        ("en-GB", "en-Latn-GB", "en-GB"),
        ("und", "en-Latn-US", "en"),
        ("und-TW", "zh-Hant-TW", "zh-TW"),
        ("zh-Hant", "zh-Hant-TW", "zh-TW"),
        ("sh", "sr-Latn-RS", "sr-Latn"),
        ("sr-ME", "sr-Latn-ME", "sr-ME"),
        ("und-Pcun", "und-Pcun-IQ", "und-Pcun"),
        ("unknown-ZZ", "unknown-ZZ", "unknown-ZZ"),
        ("unknown-Latn-GB", "unknown-Latn-GB", "unknown-Latn-GB"),
        (
            "hy-SU-fonipa-t-en-u-kn-x-y",
            "hy-Armn-AM-fonipa-t-en-u-kn-x-y",
            "hy-fonipa-t-en-u-kn-x-y",
        ),
    ] {
        let units: Vec<_> = input.encode_utf16().collect();
        let tag = parse(&units);
        for (form, expected) in [(Likely::Maximize, max), (Likely::Minimize, min)] {
            let n = form.apply(tag, None, STEP).unwrap();
            let mut out = vec![0; n];
            assert_eq!(form.apply(tag, Some(&mut out), STEP), Ok(n));
            assert_eq!(String::from_utf16(&out).unwrap(), expected, "{input}");
            assert_eq!(is_canonical(&out, STEP), Ok(true));
            assert_eq!(
                form.apply(tag, Some(&mut out[..n - 1]), STEP),
                Err(Error::Capacity)
            );
        }
    }
}

/// Restore must reject both malformed input and noncanonical spelling.
/// A failed debit during validation stays distinguishable from either.
#[test]
fn verify_canonical() {
    for bad in [
        "en--US",
        "en-u-kn-true",
        "x-foo",
        " en",
        "EN-US",
        "en-x-A",
        "en-u-ca-ca",
    ] {
        assert_eq!(
            is_canonical(&bad.encode_utf16().collect::<Vec<_>>(), STEP),
            Ok(false)
        );
    }
    assert_eq!(is_canonical(&[0xd800], STEP), Ok(false));
    let text: Vec<_> = "hy-AM-1990-t-m0-prprname-u-ca-gregory"
        .encode_utf16()
        .collect();
    let mut visits = 0;
    assert_eq!(
        is_canonical(&text, || {
            visits += 1;
            Ok::<_, Infallible>(())
        }),
        Ok(true)
    );
    for stop in 0..visits {
        let mut remaining = stop;
        assert_eq!(
            is_canonical(&text, || {
                if remaining == 0 {
                    return Err(stop);
                }
                remaining -= 1;
                Ok(())
            }),
            Err(Error::Step(stop))
        );
    }
}

fn update(source: &str, options: &Overrides<'_>) -> String {
    let units: Vec<_> = source.encode_utf16().collect();
    let tag = parse(&units);
    let count = options.apply(tag, None, STEP).unwrap();
    let mut result = vec![0; count];
    assert_eq!(options.apply(tag, Some(&mut result), STEP), Ok(count));
    assert_eq!(is_canonical(&result, STEP), Ok(true));
    String::from_utf16(&result).unwrap()
}

/// Initial canonicalization can contribute subtags outside the overridden
/// component. The final pass applies aliases to the fully updated base.
#[test]
fn language_overrides() {
    let mut options = Overrides::default();
    let language = b"ja".map(u16::from);
    assert!(
        options
            .language(LanguageField::Language, &language, STEP)
            .unwrap()
    );
    assert_eq!(update("sh-UK-1990", &options), "ja-Latn-GB-1990");
    assert_eq!(update("hy-SU", &options), "ja-AM");
    assert_eq!(update("zh-hakka", &options), "ja");
    let variants = b"heploc-Fonipa-hepburn".map(u16::from);
    assert!(
        options
            .language(LanguageField::Variants, &variants, STEP)
            .unwrap()
    );
    assert!(
        !options
            .language(LanguageField::Variants, &[], STEP)
            .unwrap()
    );
    assert_eq!(
        update("sh-1990-t-sh", &options),
        "ja-Latn-alalc97-fonipa-t-sr-latn"
    );
    let script = b"QAai".map(u16::from);
    let region = b"BU".map(u16::from);
    assert!(
        options
            .language(LanguageField::Script, &script, STEP)
            .unwrap()
    );
    assert!(
        options
            .language(LanguageField::Region, &region, STEP)
            .unwrap()
    );
    assert_eq!(update("sh", &options), "ja-Zinh-MM-alalc97-fonipa");
}

/// Replace all copies of a supplied keyword, retain unrelated fields,
/// and insert a single U extension before trailing extensions or private use.
#[test]
fn keyword_overrides() {
    let mut options = Overrides::default();
    let calendar = b"islamicC".map(u16::from);
    let numeric = b"true".map(u16::from);
    let numbering = b"Latn".map(u16::from);
    assert!(
        options
            .keyword(Keyword::NumberingSystem, &numbering, STEP)
            .unwrap()
    );
    assert!(options.keyword(Keyword::Numeric, &numeric, STEP).unwrap());
    assert!(options.keyword(Keyword::Calendar, &calendar, STEP).unwrap());
    assert!(!options.keyword(Keyword::Numeric, &[], STEP).unwrap());
    assert_eq!(
        update("en-y-abc-u-attr-hc-h12-x-u-foo", &options),
        "en-u-attr-ca-islamic-civil-hc-h12-kn-nu-latn-y-abc-x-u-foo"
    );
    assert_eq!(
        update("en-u-kn-false-ca-coptic-kn-ca", &options),
        "en-u-ca-islamic-civil-kn-nu-latn"
    );
    assert_eq!(
        update("de-y-abc-t-sh-x-u-kn-false", &options),
        "de-t-sr-latn-u-ca-islamic-civil-kn-nu-latn-y-abc-x-u-kn-false"
    );
    assert_eq!(update("en", &options), "en-u-ca-islamic-civil-kn-nu-latn");
}

/// A stop at any debit must leave both retained options intact. Retrying
/// at the exact cost changes only the requested component.
#[test]
fn interrupted_option_replacements() {
    #[derive(Debug, Eq, PartialEq)]
    struct Stop(usize);

    enum Change<'a> {
        Variants(&'a [u16]),
        Calendar(&'a [u16]),
    }

    impl<'a> Change<'a> {
        fn try_set(&self, options: &mut Overrides<'a>, allowed: usize) -> Result<usize, Stop> {
            let mut used = 0;
            let step = || {
                if used == allowed {
                    return Err(Stop(used));
                }
                used += 1;
                Ok(())
            };
            let valid = match self {
                Self::Variants(text) => options.language(LanguageField::Variants, text, step),
                Self::Calendar(text) => options.keyword(Keyword::Calendar, text, step),
            }?;
            assert!(valid);
            Ok(used)
        }
    }

    let original_variants = b"1901".map(u16::from);
    let original_calendar = b"gregory".map(u16::from);
    let variants = b"fonipa-1996".map(u16::from);
    let calendar = b"islamic-civil".map(u16::from);
    let mut options = Overrides::default();
    assert_eq!(
        options.language(LanguageField::Variants, &original_variants, STEP),
        Ok(true)
    );
    assert_eq!(
        options.keyword(Keyword::Calendar, &original_calendar, STEP),
        Ok(true)
    );
    let source = "de-u-nu-latn";
    let mut expected = "de-1901-u-ca-gregory-nu-latn";
    assert_eq!(update(source, &options), expected);
    for (edit, after) in [
        (
            Change::Variants(&variants),
            "de-1996-fonipa-u-ca-gregory-nu-latn",
        ),
        (
            Change::Calendar(&calendar),
            "de-1996-fonipa-u-ca-islamic-civil-nu-latn",
        ),
    ] {
        let cost = edit.try_set(&mut Overrides::default(), usize::MAX).unwrap();
        assert!(cost > 1);
        for allowed in 0..cost {
            assert_eq!(edit.try_set(&mut options, allowed), Err(Stop(allowed)));
            assert_eq!(update(source, &options), expected);
        }
        assert_eq!(edit.try_set(&mut options, cost), Ok(cost));
        assert_eq!(update(source, &options), after);
        expected = after;
    }
}

/// Region overrides, subdivisions, numeric territory aliases and
/// likely subtags are considered in the ECMA-402 preference order.
#[test]
fn region_preferences() {
    for (tag, expected) in [
        ("en-CA-u-rg-ukzzzz-sd-auvic", "GB,CA"),
        ("de-u-sd-fr75", "FR"),
        ("en-u-rg-419zzzz", "419,US"),
        ("zh-Hant-u-rg-840zzzz", "US,TW"),
        ("hy-u-sd-suzzzz", "RU"),
        ("zzzzz", "001"),
        ("en-u-rg-usabcde-sd-fraaa-foo", "US"),
        ("en-x-u-rg-gbzzzz", "US"),
    ] {
        let raw: Vec<_> = tag.encode_utf16().collect();
        let p =
            jillclimb_canonical_tag::RegionPreference::of(parse(&raw), || Ok::<_, ()>(())).unwrap();
        let observed: Vec<_> = p
            .regions()
            .map(|key| {
                String::from_utf8(key.to_vec())
                    .unwrap()
                    .trim_end_matches('\0')
                    .to_owned()
            })
            .collect();
        assert_eq!(observed.join(","), expected, "{tag}");
        assert!(matches!(
            jillclimb_canonical_tag::RegionPreference::of(parse(&raw), || Err("halt")),
            Err(jillclimb_canonical_tag::Error::Step("halt"))
        ));
    }
}

/// Explicit unknown scripts stay unknown. Region overrides never
/// determine the writing system.
#[test]
fn script_preferences() {
    for (tag, expected) in [
        ("und", Some(*b"Latn")),
        ("ar-Latn", Some(*b"Latn")),
        ("ar-Zzzz", Some(*b"Zzzz")),
        ("en-u-rg-egzzzz", Some(*b"Latn")),
        ("az-IR", Some(*b"Arab")),
        ("zh-TW", Some(*b"Hant")),
        ("zzzzz", None),
    ] {
        let raw: Vec<_> = tag.encode_utf16().collect();
        assert_eq!(
            jillclimb_canonical_tag::writing_system(parse(&raw), || Ok::<_, ()>(())).unwrap(),
            expected
        );
    }
}
