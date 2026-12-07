#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_case_mapping::{Case, CaseFolding, CaseMapping, Language};

fn convert(text: &str, case: Case, language: Language) -> String {
    let input: Vec<_> = text.encode_utf16().collect();
    let output: Vec<_> = CaseMapping::new(&input, case, language)
        .flatten()
        .copied()
        .collect();
    String::from_utf16(&output).unwrap()
}

/// Full string conversion can expand one character and cross script boundaries.
#[test]
fn default_conversion() {
    assert_eq!(convert("", Case::Lower, Language::Default), "");
    assert_eq!(convert("ßﬃᾀ", Case::Upper, Language::Default), "SSFFIἈΙ");
    assert_eq!(convert("İK", Case::Lower, Language::Default), "i\u{307}k");
}

/// A paired surrogate is cased as one code point. Lone surrogates terminate context.
#[test]
fn surrogates() {
    let input = [0xd800, 0xd801, 0xdc00, 0x03a3, 0xdfff, 0x03a3, 0xd800];
    let output: Vec<_> = CaseMapping::new(&input, Case::Lower, Language::Default)
        .flatten()
        .copied()
        .collect();
    assert_eq!(
        output,
        [0xd800, 0xd801, 0xdc28, 0x03c2, 0xdfff, 0x03c3, 0xd800]
    );
}

/// Ignorable characters take precedence over cased characters on both sides of sigma.
#[test]
fn final_sigma() {
    assert_eq!(
        convert(
            "Σ ΣΣ \u{345}Σ A\u{345}Σ\u{345} AΣ'A",
            Case::Lower,
            Language::Default
        ),
        "σ σς \u{345}σ a\u{345}ς\u{345} aσ'a"
    );
}

/// Turkic dot removal sees the original I and stops at class 0 or 230.
#[test]
fn turkic() {
    assert_eq!(convert("iı", Case::Upper, Language::Turkic), "İI");
    assert_eq!(
        convert(
            "İI\u{323}\u{307}\u{307}I\u{301}\u{307}IΣI",
            Case::Lower,
            Language::Turkic
        ),
        "ii\u{323}\u{307}ı\u{301}\u{307}ıσı"
    );
}

/// Lithuanian retains dots below accents and removes them after soft-dotted characters.
#[test]
fn lithuanian() {
    assert_eq!(
        convert(
            "J\u{323}\u{301}ÌI\u{323}Į\u{300}",
            Case::Lower,
            Language::Lithuanian
        ),
        "j\u{307}\u{323}\u{301}i\u{307}\u{300}i\u{323}į\u{307}\u{300}"
    );
    assert_eq!(
        convert(
            "i\u{323}\u{307}\u{307}j\u{301}\u{307}",
            Case::Upper,
            Language::Lithuanian
        ),
        "I\u{323}\u{307}J\u{301}\u{307}"
    );
}

/// Long lookahead remains interruptible and never discards the intervening input.
#[test]
fn bounded_steps() {
    let mut input = vec![0x0041, 0x03a3];
    input.resize(4098, 0x0345);
    let mut mapping = CaseMapping::new(&input, Case::Lower, Language::Default);
    assert_eq!(mapping.next(), Some([0x61].as_slice()));
    for _ in 0..4097 {
        assert_eq!(mapping.next(), Some([].as_slice()));
    }
    assert_eq!(mapping.next(), Some([0x03c2].as_slice()));
    for _ in 0..4096 {
        assert_eq!(mapping.next(), Some([0x0345].as_slice()));
    }
    assert_eq!(mapping.next(), None);
}

/// `RegExp` canonicalization never expands and has different ASCII and Unicode rules.
#[test]
fn regexp() {
    for (point, legacy, unicode) in [
        (0x0061, 0x0041, 0x0061),
        (0x017f, 0x017f, 0x0073),
        (0x0131, 0x0131, 0x0131),
        (0x212a, 0x212a, 0x006b),
        (0x00df, 0x00df, 0x00df),
        (0x1e9e, 0x1e9e, 0x00df),
        (0x1f80, 0x1f80, 0x1f80),
        (0xfb05, 0xfb05, 0xfb06),
        (0xd800, 0xd800, 0xd800),
        (0x1_0400, 0x1_0400, 0x1_0428),
    ] {
        assert_eq!(CaseFolding::Legacy.canonicalize(point), legacy);
        assert_eq!(CaseFolding::Unicode.canonicalize(point), unicode);
    }
    for point in [0x0398, 0x03b8, 0x03d1, 0x03f4] {
        let mut class: Vec<_> = CaseFolding::Unicode.equivalents(point).collect();
        class.sort_unstable();
        assert_eq!(class, [0x0398, 0x03b8, 0x03d1, 0x03f4]);
    }
}
