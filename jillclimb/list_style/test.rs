//! Check the English list separators against the pinned CLDR patterns.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;

use list_style::{Format, Style, Type};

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
