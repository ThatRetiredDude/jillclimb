//! ECMA-402 language tag grammar and work accounting.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_language_tag::{Keyword, LanguageField, LanguageTag, is_well_formed_type};

fn parse(units: &[u16]) -> Option<LanguageTag<'_>> {
    LanguageTag::parse(units, || Ok::<_, ()>(())).unwrap()
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// The base name and extension slices retain the caller's spelling.
#[test]
fn subtag_boundaries() {
    let text = units("qaa-LaTn-419-variant-1234-A-other-x-1");
    let tag = parse(&text).unwrap();
    assert_eq!(tag.language(), units("qaa"));
    assert_eq!(tag.script().unwrap(), units("LaTn"));
    assert_eq!(tag.region().unwrap(), units("419"));
    assert_eq!(tag.variants(), units("variant-1234"));
    assert_eq!(tag.extensions(), units("A-other-x-1"));
    let text = units("de-1901");
    let tag = parse(&text).unwrap();
    assert_eq!(tag.script(), None);
    assert_eq!(tag.region(), None);
    assert_eq!(tag.variants(), units("1901"));
    assert!(tag.extensions().is_empty());
}

/// Validate each option independently, rejecting extra components and
/// case-insensitive duplicates even when supplied outside the initial tag.
#[test]
fn language_options() {
    let step = || Ok::<_, ()>(());
    for (field, good, bad) in [
        (LanguageField::Language, "EN", "US-CA"),
        (LanguageField::Language, "abcdefgh", "Latn"),
        (LanguageField::Script, "LaTn", "Kana"),
        (LanguageField::Region, "001", "１２"),
        (LanguageField::Region, "GB", "GB-"),
        (LanguageField::Variants, "1990-fooBar", "foobar-FOOBAR"),
        (LanguageField::Variants, "phonetic", "abcde-"),
        (LanguageField::Variants, "1abC", "abcD"),
    ] {
        assert_eq!(field.accepts(&units(good), step), Ok(true));
        for text in [bad, "", "-", "qaaaa--qbbbb"] {
            assert_eq!(field.accepts(&units(text), step), Ok(false));
        }
    }
    let mut remaining = 4;
    assert_eq!(
        LanguageField::Variants.accepts(&units("first-second-third"), || {
            remaining -= 1;
            if remaining == 0 { Err(42) } else { Ok(()) }
        }),
        Err(42)
    );
}

/// Duplicate keys are allowed. Main, transformed and private variants
/// are separate namespaces. A tag need not name a supported locale.
#[test]
fn well_formed() {
    for text in [
        "en",
        "und",
        "abcdefgh",
        "de-CH-1901",
        "ja-t-it",
        "en-a-zz-1-zz",
        "en-variant-t-de-Latn-CH-variant-m0-ungegn",
        "en-t-k0-one-K0-two-u-attr-attr-ca-buddhist-CA-iso8601",
        "en-u-0a-foo-cc-x-a-b",
        "en-U-nu-latn-X-u-u-x-x",
    ] {
        assert!(parse(&units(text)).is_some(), "{text}");
    }
}

/// Reject legacy syntax, malformed fields, lone surrogates and
/// case-insensitive duplicates of variants and extension singletons.
#[test]
fn malformed() {
    for text in [
        "",
        "x-test",
        "root",
        "Latn-US",
        "en_US",
        "-en",
        "e",
        "abcdefghi",
        "en-abc",
        "en-AB-CD",
        "en-419-419",
        "en-Latn-Latn",
        "en-ab23",
        "en-foobar-FooBar",
        "en-t-de-variant-VARIANT",
        "en-a-aa-A-bb",
        "en-7-aa-7-bb",
        "en-u",
        "en-a-u-ca",
        "en-u-a0",
        "aa-u-aa-aa-a0",
        "en-U-cc-U-dd",
        "en-u-123456789",
        "en-t-latn",
        "en-t-k0",
        "en-t-k0-ab",
        "en-t-0a-abc",
        "en-x",
        "en-x-a-",
        "en-x--a",
        "en--US",
        "en-",
        "Ka",
        "en-ıS",
    ] {
        assert!(parse(&units(text)).is_none(), "{text}");
    }
    assert!(parse(&[0x65, 0x6e, 0x2d, 0xd800, 0x61]).is_none());
}

/// Every scan, including variant duplicate checks, can stop without
/// confusing a terminal budget error with a malformed tag.
#[test]
fn limits_and_retry() {
    check_debits("en-aaaaa-bbbbb-ccccc-t-de-aaaaa-ddddd-u-nu-latn-x-aa-bb");
    check_debits("en-a-abc-def");
}

fn check_debits(input: &str) {
    let text = units(input);
    let mut cost = 0;
    let tag = LanguageTag::parse(&text, || {
        cost += 1;
        Ok::<_, ()>(())
    })
    .unwrap();
    assert!(tag.is_some());
    for allowed in 0..=cost {
        let mut remaining = allowed;
        let result = LanguageTag::parse(&text, || {
            if remaining == 0 {
                return Err(allowed);
            }
            remaining -= 1;
            Ok(())
        });
        if allowed < cost {
            assert_eq!(result.unwrap_err(), allowed);
        } else {
            assert!(result.unwrap().is_some());
        }
        assert_eq!(remaining, 0);
    }
}

/// Unicode keyword lookup stops at extension boundaries, takes the first
/// duplicate key and preserves empty and multi-subtag values.
#[test]
fn keywords() {
    let text = units("en-a-ca-other-U-attr-CA-Islamic-CIVIL-ca-gregory-kn-HC-h23-x-nu-latn");
    let tag = parse(&text).unwrap();
    let keyword = |key| {
        tag.keyword(key, || Ok::<_, ()>(()))
            .unwrap()
            .map(|s| String::from_utf16(s).unwrap())
    };
    assert_eq!(keyword(Keyword::Calendar).as_deref(), Some("Islamic-CIVIL"));
    assert_eq!(keyword(Keyword::HourCycle).as_deref(), Some("h23"));
    assert_eq!(keyword(Keyword::Numeric).as_deref(), Some(""));
    assert_eq!(keyword(Keyword::NumberingSystem), None);
    for input in [
        "en-x-u-ca-gregory",
        "en-a-ca-gregory",
        "en-u-attr-a-ca-gregory",
    ] {
        let text = units(input);
        assert_eq!(
            parse(&text)
                .unwrap()
                .keyword(Keyword::Calendar, || Ok::<_, ()>(()))
                .unwrap(),
            None
        );
    }
    assert_eq!(tag.keyword(Keyword::Calendar, || Err(42)), Err(42));
}

/// Intl calendar and numbering-system type options obey the same bounded
/// subtag grammar regardless of whether the type is supported.
#[test]
fn option_types() {
    for input in ["abc", "12345678", "islamic-civil", "A12-3456"] {
        assert!(is_well_formed_type(&units(input), || Ok::<_, ()>(())).unwrap());
    }
    for input in [
        "",
        "a",
        "ab",
        "abcdefghi",
        "abc--123",
        "-abc",
        "abc-",
        "abd-ñçè",
        "a_b",
        "🦆xy",
    ] {
        assert!(!is_well_formed_type(&units(input), || Ok::<_, ()>(())).unwrap());
    }
    let input = units("aaa-bbb-ccc");
    let mut steps = 0;
    assert_eq!(
        is_well_formed_type(&input, || {
            steps += 1;
            if steps == 3 { Err(17) } else { Ok(()) }
        }),
        Err(17)
    );
    assert_eq!(steps, 3);
}

/// The two Sunday spellings produce the same ISO day. All other
/// numeric and noncanonical strings remain outside the conversion table.
#[test]
fn weekday_mapping() {
    for n in 0_u8..=7 {
        let name = jillclimb_language_tag::weekday_name(&[u16::from(b'0' + n)]).unwrap();
        let expected = if n == 0 { 7 } else { n };
        assert_eq!(
            jillclimb_language_tag::weekday_number(&name.map(u16::from)),
            Some(expected)
        );
    }
    for invalid in ["01", "8", "sunday", "", "MON", "Ⅳ", "sun-day"] {
        let text: Vec<_> = invalid.encode_utf16().collect();
        assert_eq!(jillclimb_language_tag::weekday_name(&text), None);
        assert_eq!(jillclimb_language_tag::weekday_number(&text), None);
    }
}

/// Neither the transformed base nor the first keyword ends suffix validation.
#[test]
fn nested_base_and_duplicate_keywords_require_a_complete_tag() {
    for suffix in ["-a0", "-U-ca", "-a", "-x", "-x-"] {
        let text = units(&format!("en-t-de-u-ca-gregory-ca-buddhist{suffix}"));
        assert!(parse(&text).is_none(), "{suffix}");
    }
    let text = units("en-t-de-u-ca-gregory-ca-buddhist-x-a0");
    let tag = parse(&text).unwrap();
    let value = tag.keyword(Keyword::Calendar, || Ok::<_, ()>(())).unwrap();
    assert_eq!(value.unwrap(), units("gregory"));
}
