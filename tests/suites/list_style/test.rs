//! Check ordered list patterns and their locale inheritance.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;

use jillclimb_list_style::{Format, Locale, Style, Type};

/// Each pattern contains the two placeholders in order and exactly the
/// separator used at that position, including the two-element special case.
#[test]
fn all_patterns() {
    let source = fs::read_to_string(env::var_os("ENGLISH").unwrap()).unwrap();
    for (kind, prefix) in [
        (Type::Conjunction, "standard"),
        (Type::Disjunction, "or"),
        (Type::Unit, "unit"),
    ] {
        for (style, suffix) in [
            (Style::Long, ""),
            (Style::Short, "-short"),
            (Style::Narrow, "-narrow"),
        ] {
            let pattern = Format::new(kind, style);
            let opening = if pattern == Format::default() {
                String::from("<listPattern>")
            } else {
                format!("<listPattern type=\"{prefix}{suffix}\">")
            };
            let (_, rest) = source.split_once(&opening).unwrap();
            let (parts, _) = rest.split_once("</listPattern>").unwrap();
            for (name, count, index) in [
                ("start", 4, 1),
                ("middle", 4, 2),
                ("end", 4, 3),
                ("2", 2, 1),
            ] {
                let separator = pattern
                    .separator(count, index)
                    .unwrap()
                    .replace('&', "&amp;");
                let expected = format!(
                    "<listPatternPart type=\"{name}\">{{0}}{separator}{{1}}</listPatternPart>"
                );
                assert!(parts.contains(&expected), "{opening} {expected}");
            }
            for (count, index) in [(0, 0), (1, 0), (1, 1), (3, 0), (1, usize::MAX)] {
                assert_eq!(pattern.separator(count, index), None);
            }
            assert_eq!(
                pattern.separator(usize::MAX, usize::MAX - 1),
                pattern.separator(3, 2)
            );
        }
    }
}

/// Regional data can override one position while inheriting the rest.
/// Root aliases must refer back to the requested locale.
#[test]
fn inherited_positions() {
    use Style::{Long, Narrow, Short};
    use Type::{Conjunction, Disjunction, Unit};

    for (locale, kind, style, initial, end, pair) in [
        (Locale::German, Unit, Short, ", ", " und ", ", "),
        (Locale::English, Conjunction, Short, ", ", ", & ", " & "),
        (
            Locale::IndianEnglish,
            Conjunction,
            Short,
            ", ",
            " and ",
            " and ",
        ),
        (Locale::IndianEnglish, Conjunction, Narrow, ", ", ", ", ", "),
        (
            Locale::Japanese,
            Disjunction,
            Long,
            "、",
            "、または",
            "または",
        ),
        (
            Locale::Korean,
            Disjunction,
            Narrow,
            ", ",
            " 또는 ",
            " 또는 ",
        ),
        (Locale::Portuguese, Unit, Narrow, " ", " ", " "),
        (Locale::EuropeanPortuguese, Unit, Narrow, ", ", " e ", " e "),
        (Locale::Chinese, Conjunction, Long, "、", "和", "和"),
        (
            Locale::TraditionalChinese,
            Conjunction,
            Narrow,
            "、",
            "和",
            "、",
        ),
        (Locale::Taiwan, Conjunction, Narrow, "、", "和", "、"),
    ] {
        let format = Format::new(kind, style).with_locale(locale);
        assert_eq!(format.separator(4, 1), Some(initial), "{format:?}");
        assert_eq!(format.separator(4, 2), Some(initial), "{format:?}");
        assert_eq!(format.separator(4, 3), Some(end), "{format:?}");
        assert_eq!(format.separator(2, 1), Some(pair), "{format:?}");
    }
}

/// Adjacent placeholders have no intervening literal. Empty text
/// must remain distinguishable from an empty list element.
#[test]
fn adjacent_placeholders() {
    for locale in [
        Locale::Chinese,
        Locale::TraditionalChinese,
        Locale::Taiwan,
        Locale::Japanese,
    ] {
        for style in [Style::Long, Style::Short, Style::Narrow] {
            let format = Format::new(Type::Unit, style).with_locale(locale);
            let literal = if locale == Locale::Chinese || style == Style::Narrow {
                None
            } else {
                Some(" ")
            };
            for (count, index) in [(2, 1), (4, 1), (4, 2), (4, 3)] {
                assert_eq!(format.separator(count, index), literal, "{format:?}");
            }
        }
    }
}

/// Option names are exact and reject non-scalar UTF-16, casing changes
/// and valid names followed by extra code units.
#[test]
fn option_names() {
    for style in [Style::Long, Style::Short, Style::Narrow] {
        let mut units: Vec<_> = style.name().encode_utf16().collect();
        assert_eq!(Style::parse(&units), Some(style));
        units.push(0);
        assert_eq!(Style::parse(&units), None);
    }
    for kind in [Type::Conjunction, Type::Disjunction, Type::Unit] {
        let mut units: Vec<_> = kind.name().encode_utf16().collect();
        assert_eq!(Type::parse(&units), Some(kind));
        units.push(0xd800);
        assert_eq!(Type::parse(&units), None);
    }
    assert_eq!(Style::parse(&b"Short".map(u16::from)), None);
    assert_eq!(Type::parse(&b"unit ".map(u16::from)), None);
}
