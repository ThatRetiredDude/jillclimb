#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use canonical_tag::{Error, canonicalize};
use language_tag::LanguageTag;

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
    ]);
}
